#!/usr/bin/env python3
"""Pressure-test one native Vessel on Linux with isolated loopback and synthetic state."""

import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
import hashlib
import http.client
import json
from pathlib import Path
import random
import shlex
import sqlite3
import stat
import subprocess
import tempfile
import threading
import time
from urllib.parse import urlencode

from vessel_migration import Case, CleanDevice, GIT_ENV, POD, PW, SIGNING_KEY, git, make_repo

PROJECT = "chaos-suite"
FLEET = "/api/vessel/fleet/report"
ROUNDS = 50
OPERATIONS = 1_000
SHA = hashlib.sha256(b"fixture").hexdigest()


def until(predicate, description, seconds=10):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(0.01)
    raise AssertionError(description)


def race(pool, rng, *actions):
    barrier = threading.Barrier(len(actions), timeout=10)

    def run(action, delay):
        barrier.wait()
        time.sleep(delay)
        return action()

    jobs = [pool.submit(run, action, rng.uniform(0, 0.025)) for action in actions]
    return [job.result() for job in jobs]


def response(case, method, path, allowed, **kwargs):
    status, _, payload = case.request(method, path, **kwargs)
    case.check(status in allowed, f"{method} {path} returned {status}, allowed {allowed}")
    return status, json.loads(payload) if payload else None


def kill_case(case, checkpoint):
    case.proc.kill()
    case.check(case.proc.wait(5) == -9, f"fixture listener killed at {checkpoint}")


def file_path(name):
    return "/api/vessel/files?" + urlencode({"project": PROJECT, "path": name})


def upload_pressure(case, owner, shared):
    def stream(name, mode, release=None):
        conn = http.client.HTTPConnection("127.0.0.1", case.port, timeout=42)
        chunk = b"u" * 4096
        frame = f"{len(chunk):x}\r\n".encode() + chunk + b"\r\n"
        try:
            conn.putrequest("PUT", file_path(name))
            conn.putheader("Cookie", owner)
            conn.putheader("X-Bridge", "1")
            conn.putheader("Transfer-Encoding", "chunked")
            conn.endheaders(frame)
            if release is not None:
                assert release.wait(15), "upload stage not released"
            if mode == "cancel":
                return None
            if mode == "complete":
                for _ in range(15):
                    conn.send(frame)
                conn.send(b"0\r\n\r\n")
            result = conn.getresponse()
            result.read()
            return result.status
        finally:
            conn.close()

    stages = lambda: list(shared.glob(".vessel-upload-*"))
    with ThreadPoolExecutor(max_workers=16) as pool:
        release = threading.Event()
        try:
            slow = [pool.submit(stream, f"slow-{i}", "idle") for i in range(4)]
            gone = [pool.submit(stream, f"gone-{i}", "cancel", release) for i in range(2)]
            good = [pool.submit(stream, f"good-{i}", "complete", release) for i in range(2)]
            until(lambda: len(stages()) == 8, "eight streams must actually occupy all upload slots")
            burst = threading.Barrier(8, timeout=10)

            def compete(path):
                burst.wait()
                return stream(path, "idle")

            deny = [pool.submit(compete, f"excess-{i}") for i in range(6)]
            bad = [pool.submit(compete, path) for path in ("../fixture-escape", ".env")]
            for job in deny:
                case.check(job.result() == 429, "extra simultaneous upload must be back-pressured")
            for job in bad:
                case.check(job.result() == 400, "illegal path must be rejected before allocating a slot")
        finally:
            release.set()
        for job in gone:
            case.check(job.result() is None, "client disconnected after a staged chunk")
        for job in good:
            case.check(job.result() == 201, "normal chunked stream committed")
        until(lambda: len(stages()) == len(slow), "disconnects and completed uploads must release staging")
        for job in slow:
            case.check(job.result() == 408, "idle upload must use the real 30-second timeout")
        until(lambda: not stages(), "timeout must unlink every staged upload")

        release = threading.Event()
        try:
            retry = [pool.submit(stream, f"recovered-{i}", "complete", release) for i in range(8)]
            until(lambda: len(stages()) == 8, "eight upload slots must be reusable")
        finally:
            release.set()
        for job in retry:
            case.check(job.result() == 201, "every reclaimed slot accepts another upload")
    names = {p.name for p in shared.iterdir()}
    expected = {f"recovered-{i}" for i in range(8)} | {"good-0", "good-1"}
    case.check(names == expected and all((shared / f).stat().st_size == 65536 for f in names),
               "only ten intended uploads exist, each with the complete 64 KiB payload")
    case.check(not (shared.parent / "fixture-escape").exists(), "no project escape or staging residue")


def merge_restart(case, repo, merge, verify, pool):
    fault = case.root / "merge-gate"
    fault.mkdir()
    stage, ready, release, done = (fault / name for name in ("stage", "ready", "release", "done"))
    hook = repo / "hooks/reference-transaction"
    hook.write_text(
        "#!/bin/sh\n"
        f"gate={shlex.quote(str(fault))}\n"
        'test "$1" = "$(cat "$gate/stage")" || exit 0\n'
        'printf "%s\\n" "$1" > "$gate/ready"\n'
        'for i in $(seq 1 700); do test ! -e "$gate/release" || break; sleep .01; done\n'
        'touch "$gate/done"\n'
        'test "$1" != prepared\n'
    )
    hook.chmod(0o700)
    try:
        for phase in ("prepared", "committed"):
            stage.write_text(phase)
            for marker in (ready, release, done):
                marker.unlink(missing_ok=True)
            pending = pool.submit(merge)
            try:
                until(lambda: ready.is_file() and ready.read_text().strip() == phase, f"Git never reached {phase}")
                case.check(ready.read_text().strip() == phase, "correct reference transaction checkpoint")
                verify(phase)
                kill_case(case, f"Git {phase}")
                try:
                    pending.result(timeout=7)
                except (http.client.RemoteDisconnected, ConnectionResetError):
                    pass
                else:
                    raise AssertionError(f"merge responded before leaving {phase}")
            finally:
                release.touch()
            until(done.exists, f"Git hook never released {phase}")
            until(lambda: not list(repo.rglob("*.lock")), "Git left reference locks after restart")
            case.stop()
            case.start()
            verify(phase)
    finally:
        hook.unlink(missing_ok=True)


def proof_pressure(case, owner, sessions, link, admin, rng):
    root = f"/v1/projects/{PROJECT}"
    thread = case.call("POST", root + "/threads", 201, session=owner,
                       body={"title": "Vessel pressure checks", "request_id": "chaos-thread"})[1]["id"]
    thread_path = f"{root}/threads/{thread}"
    command = ["git", "diff", "--check", "HEAD^", "HEAD"]
    command_hash = hashlib.sha256(json.dumps(command, separators=(",", ":")).encode()).hexdigest()
    draft = {"worker": "worker", "tester": "runner", "command": command, "paths": ["notes.txt"], "max_files": 1,
             "reviewers": [{"member": "review-a", "provider": "openai"}, {"member": "review-b", "provider": "google"}]}
    work = str(case.work_root / PROJECT)
    bare = str(case.git_root / f"{PROJECT}.git")
    expected_refs = {}
    results = Counter()

    def ref(name):
        got = subprocess.run(["git", "--git-dir", bare, "rev-parse", "--verify", "--quiet", name],
                             env=GIT_ENV, capture_output=True, text=True, timeout=10)
        case.check(got.returncode in (0, 1), "inspect fixture Git reference")
        return got.stdout.strip() or None

    modes = [["acl", "task", "head"][i % 3] for i in range(ROUNDS)]
    rng.shuffle(modes)
    with ThreadPoolExecutor(max_workers=5) as pool:
        for turn, mode in enumerate(("restart", *modes)):
            task = case.call("POST", f"{POD}/task?project={PROJECT}", 201, session=owner,
                             body={**draft, "title": f"Pressure check {turn}"})[1]
            work_id, source, base = task["work_id"], task["source_ref"], task["base_sha"]
            target = task["target_ref"]
            marker = f"refs/vessel/merged/{hashlib.sha256(PROJECT.encode()).hexdigest()}/{work_id}"
            git("-C", work, "checkout", "--quiet", "--detach", base)
            with (Path(work) / "notes.txt").open("a") as notes:
                notes.write(f"Fixture line {turn}\n")
            git("-C", work, "add", "notes.txt")
            git("-C", work, "commit", "-qm", f"Pressure round {turn}")
            git("-C", work, "push", "--quiet", bare, f"HEAD:{source}")
            head = ref(source)
            case.check(head is not None and head != base, "fixture handback commit landed")
            test = subprocess.run(command, cwd=work, env=GIT_ENV, capture_output=True, check=True, timeout=10)
            test_hash = hashlib.sha256(test.stdout + test.stderr).hexdigest()

            def evidence(actor, kind, allowed=(200,), **record):
                return response(case, "POST", f"{POD}/evidence?project={PROJECT}", allowed, session=sessions[actor],
                                body={"work_id": work_id, "head_sha": head, "type": kind, **record})

            def test_record(exit_code, allowed=(200,)):
                return evidence("runner", "test", allowed, command_sha256=command_hash,
                                exit_code=exit_code, output_sha256=test_hash)

            evidence("worker", "handback")
            test_record(0)
            for reviewer in ("review-a", "review-b"):
                evidence(reviewer, "review", verdict="pass", report_sha256=SHA)
            case.call("POST", thread_path + "/help", 201, session=owner,
                      body={"work_id": work_id, "repo": PROJECT, "branch": source.removeprefix("refs/heads/"),
                            "goal": "Verify one changed line", "prompt": "Review the fixture", "criteria": command,
                            "to_member": "worker"})
            help_path = f"{root}/help/{work_id}"
            case.call("POST", help_path + "/accept", bearer=link, body={})
            proof = {"base_sha": base, "head_sha": head, "test_exit_code": 0, "review": "pass", "summary": "Fixture test complete",
                     "diff_stat": [{"path": "notes.txt", "insertions": 1, "deletions": 0}]}
            merge_body = {"work_id": work_id, "head_sha": head}

            def handback(allowed=(200, 403, 409)):
                return response(case, "POST", help_path + "/return", allowed, bearer=link, body=proof)

            def merge(allowed=(200, 403, 409)):
                return response(case, "POST", f"{POD}/merge?project={PROJECT}", allowed, session=owner, body=merge_body)

            def grant(level):
                return admin("grant", {"member": "runner", "project": PROJECT, "level": level})

            def move(to, old):
                git("-c", "core.filesRefLockTimeout=2000", "--git-dir", bare, "update-ref", source, to, old)

            if mode == "restart":
                def verify(phase):
                    committed = phase == "committed"
                    case.check(ref(source) == head and ref(target) == (head if committed else base)
                               and ref(marker) == (head if committed else None),
                               f"atomic target/marker at {phase} before and after restart")

                merge_restart(case, Path(bare), merge, verify, pool)
                handback((200,))
                move(base, head)
                for _ in range(2):
                    case.check(merge((200,))[1]["merged_sha"] == head, "replay recovers the committed merge")
                expected_refs.update({marker: head, target: head, source: base})
                print("PASS PoW killed at Git prepared and committed checkpoints; refs atomic and replay identical", flush=True)
                continue

            changes = {"acl": lambda: grant(""), "task": lambda: test_record(1, (200, 409)), "head": lambda: move(base, head)}
            left, right, first, second, _ = race(pool, rng, handback, handback, merge, merge, changes[mode])
            results[mode] += 1
            results["returns_rejected"] += sum(code != 200 for code, _ in (left, right))
            results["merges_rejected"] += sum(code != 200 for code, _ in (first, second))
            merged = first[0] == 200 or second[0] == 200
            returned = left[0] == 200 or right[0] == 200
            case.check(all(row["merged_sha"] == head for code, row in (first, second) if code == 200), "merge responses agree")
            case.check(ref(marker) == (head if merged else None) and ref(target) == (head if merged else base),
                       "atomic target/marker state exactly matches the reported merge result")
            with sqlite3.connect(case.db) as db:
                state, = db.execute("SELECT status FROM help_cards WHERE project_id=? AND work_id=?", (PROJECT, work_id)).fetchone()
                n, = db.execute("SELECT count(*) FROM chat_messages WHERE project_id=? AND kind='receipt' AND text=?",
                                (PROJECT, f"{work_id} · 验收通过")).fetchone()
                case.check((state, n) == (("returned", 1) if returned else ("accepted", 0)),
                           "racing returns leave one receipt or zero with exactly the matching card state")
            if mode == "acl":
                grant("ro")
            elif mode == "head":
                move(head, base)
            elif not merged:
                test_record(0)
            handback((200,))
            if not merged:
                a, b = race(pool, rng, lambda: merge((200,)), lambda: merge((200,)))
                case.check(a[1]["merged_sha"] == b[1]["merged_sha"] == head, "two same-work commits both return the recorded SHA")
            move(base, head)
            case.check(merge((200,))[1]["merged_sha"] == head, "same work replays after the source ref moves")
            expected_refs.update({marker: head, target: head, source: base})
    git("--git-dir", bare, "fsck", "--full")
    raw = subprocess.check_output(["git", "--git-dir", bare, "show-ref"], text=True, env=GIT_ENV, timeout=10)
    got_refs = {name: sha for sha, name in (line.split() for line in raw.splitlines())}
    case.check(got_refs == expected_refs and not list(Path(bare).rglob("*.lock")), "no stray refs or locks after Git fsck")
    with sqlite3.connect(case.db) as db:
        count, unique = db.execute("SELECT count(*), count(DISTINCT text) FROM chat_messages WHERE kind='receipt'").fetchone()
    case.check((count, unique) == (ROUNDS + 1, ROUNDS + 1), "exactly one public receipt per work after recovery")
    case.check(results["returns_rejected"] > 0 and results["merges_rejected"] > 0, "the race must exercise failing competitors")
    print(f"PoW race outcomes {dict(results)}", flush=True)


def clean_pressure(case, desktop, rng):
    results = Counter()
    with ThreadPoolExecutor(max_workers=3) as pool:
        for _ in range(ROUNDS):
            desktop.grant_index()
            card = desktop.card()
            claim = desktop.signed(card, "claim")
            receipt = desktop.signed(card, "receipt", "applied")

            def write(route, allowed, body):
                return response(case, "POST", "/api/vessel/clean/" + route, allowed, bearer=desktop.link, body=body)

            given, revoked, checked = race(pool, rng, lambda: write("claim", (200, 403), claim),
                                           lambda: write("revoke", (200,), {}),
                                           lambda: write("receipt", (200, 403, 409), receipt))
            results[revoked[1]["state"]] += 1
            if given[0] == 200:
                results["claimed"] += 1
                applied = desktop.node("POST", "receipt", body=receipt)
                case.check(applied["state"] == "applied", "the claimed generation can settle even after revoke")
            else:
                case.check(checked[0] != 200, "revoke before claim cannot apply a receipt")
                desktop.node("POST", "receipt", 403, body=receipt)
            expected = "applied" if given[0] == 200 else "revoked"
            assert_clean_rows(case, card, expected)
            case.check(desktop.node("GET", "grant")["state"] == "revoked", "last in-flight receipt finishes revocation")
    print(f"Cleanup race outcomes {dict(results)}", flush=True)

    desktop.grant_index()
    card = desktop.card()
    permit = desktop.node("POST", "claim", body=desktop.signed(card, "claim"))
    case.check(permit["state"] == "inflight", "claim is durable before deliberate process loss")
    case.check(desktop.node("POST", "revoke", body={})["state"] == "revoking_after_inflight", "in-flight revoke is explicit")
    kill_case(case, "cleanup receipt pending")
    case.stop()
    case.start()
    case.check(desktop.node("GET", "grant")["state"] == "revoking_after_inflight", "crash preserves outstanding execution right")
    assert_clean_rows(case, card, "inflight")
    receipt = desktop.signed(card, "receipt", "applied")
    original = desktop.node("POST", "receipt", body=receipt)
    case.check(desktop.node("POST", "receipt", body=receipt) == original, "replayed final receipt returns the same result")
    case.check(desktop.node("GET", "grant")["state"] == "revoked", "recovered receipt settles revoked")
    assert_clean_rows(case, card, "applied")
    case.check(Path(desktop.path).read_bytes() == b"fixture", "Vessel never moved the desktop fixture")


def sqlite_busy_pressure(case, desktop):
    generation = desktop.grant_index()
    body = {"generation": generation, "rows": [desktop.row]}
    with closing(sqlite3.connect(case.db, timeout=0, isolation_level=None)) as holder:
        holder.execute("BEGIN IMMEDIATE")
        try:
            with closing(sqlite3.connect(case.db, timeout=0, isolation_level=None)) as probe:
                try:
                    probe.execute("BEGIN IMMEDIATE")
                except sqlite3.OperationalError as error:
                    case.check(error.sqlite_errorcode == sqlite3.SQLITE_BUSY, "SQLite reports real write contention")
                else:
                    raise AssertionError("fixture lock did not contend")
            desktop.node("POST", "index", 503, body=body)
        finally:
            holder.execute("ROLLBACK")
        holder.execute("BEGIN IMMEDIATE")
        sent = threading.Event()
        with ThreadPoolExecutor(max_workers=1) as pool:
            retry = pool.submit(desktop.node, "POST", "index", body=body, sent=sent)
            try:
                case.check(sent.wait(2) and not retry.done(), "retry is in flight while the database is locked")
            finally:
                holder.execute("ROLLBACK")
            case.check(retry.result(timeout=8)["ok"], "pending write succeeds when the SQLite lock is released")
    case.check(desktop.node("POST", "index", body=body)["ok"], "replayed index remains idempotent")
    with closing(sqlite3.connect(case.db)) as app:
        case.check(app.execute("PRAGMA integrity_check").fetchall() == [("ok",)], "SQLite recovery integrity")
    print("PASS SQLite BUSY: timeout returned 503, in-flight retry resumed, replay and integrity verified", flush=True)


def assert_clean_rows(case, card, expected):
    with sqlite3.connect(case.db) as db:
        case.check(db.execute("PRAGMA integrity_check").fetchall() == [("ok",)], "SQLite integrity_check")
        row = db.execute("SELECT c.state,d.grant_doc,d.index_doc FROM vessel_clean_cards c JOIN vessel_clean_devices d "
                         "USING(member,device) WHERE c.id=?", (card["id"],)).fetchall()
    case.check(row == [(expected, None, "[]")], "card transition and revoked device index are consistent")


def directory_sync_fault(case):
    """Fail the real fsync syscall only on this fixture state directory while armed."""
    source = case.root / "fsync-fixture.c"
    library = case.root / "fsync-fixture.so"
    source.write_text(r"""
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <unistd.h>

int fsync(int fd) {
    struct stat st;
    const char *state = getenv("BRIDGE_CHAOS_STATE");
    if (state && fstat(fd, &st) == 0 && S_ISDIR(st.st_mode)) {
        char name[64], path[4096];
        snprintf(name, sizeof(name), "/proc/self/fd/%d", fd);
        ssize_t n = readlink(name, path, sizeof(path) - 1);
        if (n >= 0) {
            path[n] = '\0';
            if (strcmp(path, state) == 0) {
                if (faccessat(fd, ".pause-clean-sync", F_OK, 0) == 0
                        && faccessat(fd, "clean-manifest.ed25519", F_OK, 0) == 0) {
                    int ready = openat(fd, ".clean-sync-ready", O_WRONLY | O_CREAT | O_CLOEXEC, 0600);
                    if (ready >= 0) close(ready);
                    for (int i = 0; i < 1200 && faccessat(fd, ".pause-clean-sync", F_OK, 0) == 0; i++)
                        usleep(5000);
                }
                if (faccessat(fd, ".fail-fleet-sync", F_OK, 0) == 0) {
                    errno = EIO;
                    return -1;
                }
            }
        }
    }
    return (int)syscall(SYS_fsync, fd);
}
""")
    subprocess.run(["cc", "-shared", "-fPIC", "-Wall", "-Wextra", "-Werror", "-o", str(library), str(source)],
                   check=True, capture_output=True, timeout=30)
    case.env.update(LD_PRELOAD=str(library), BRIDGE_CHAOS_STATE=str(case.state))


def manifest_pressure(case):
    pause = case.state / ".pause-clean-sync"
    ready = case.state / ".clean-sync-ready"
    key = case.state / SIGNING_KEY
    case.check(not key.exists(), "key publication starts with empty synthetic state")
    pause.touch()

    def public():
        return subprocess.check_output([case.binary, "ops", "clean-public-key", "--state", str(case.state)],
                                       env=GIT_ENV, text=True, timeout=5)

    with ThreadPoolExecutor(max_workers=1) as pool:
        starting = pool.submit(case.start)
        try:
            until(ready.exists, "signing key was not published before directory sync")
            before = public()
            kill_case(case, "clean-manifest.ed25519 pre-directory-fsync")
            try:
                starting.result(timeout=5)
            except AssertionError as error:
                case.check("exited before opening its listener" in str(error), "listener had not started")
            else:
                raise AssertionError("listener started before key directory fsync")
        finally:
            pause.unlink()
    case.stop()
    case.start()
    meta = key.stat()
    case.check(public() == before and stat.S_IMODE(meta.st_mode) == 0o600 and meta.st_size == 32 and meta.st_nlink == 1,
               "restart reuses the same published key and private mode")
    case.check(not list(case.state.glob(".clean-manifest-*.tmp")), "no staged key residue")
    print("PASS clean-manifest.ed25519: killed after publication before fsync, restart reused the public key", flush=True)


def rss_kib(pid, label):
    for line in Path(f"/proc/{pid}/status").read_text().splitlines():
        if line.startswith(label + ":"):
            return int(line.split()[1])
    raise AssertionError(f"missing {label} from the fixture process")


def fleet_pressure(case, owner, admin):
    links = [admin("link-token", {"member": "worker", "device": f"health-{i:02d}"})["token"] for i in range(50)]
    reports = [{"status": "online", "disks": [{"id": "data", "used_pct": pct, "used": 529, "total": 1000}]}
               for pct in [96.0] + [-52.9] * 25 + [60.0] * 24]

    def report(i):
        # The cold burst queues 50 serialized durable replacements on the data disk.
        return case.call("POST", FLEET, bearer=links[i], body=reports[i], timeout=45)[1]

    alert_path = "/api/vessel/alerts"
    fault = case.state / ".fail-fleet-sync"
    fault.touch()
    try:
        case.check(report(0)["durability"] == "pending_directory_sync", "real directory fsync failure after rename")
        before, = case.call("GET", alert_path, session=owner)[1]["alerts"]
    finally:
        fault.unlink()
    with ThreadPoolExecutor(max_workers=50) as pool:
        gate = threading.Barrier(50, timeout=10)

        def first(i):
            gate.wait()
            return report(i)

        for row in pool.map(first, range(50)):
            case.check(row["durability"] == "confirmed", "concurrent fleet report fully applied")
    fleet = case.call("GET", "/api/fleet", session=owner)[1]["devices"]
    disks = [row["disks"][0] for row in fleet]
    case.check(len(fleet) == 50 and sum(d["status"] == "unknown" and d["used_pct"] is None for d in disks) == 25,
               "50 devices survive concurrent writes and 25 negative readings stay unknown")
    saved = json.loads((case.state / "fleet.json").read_text())
    case.check(sum(row["disks"][0]["used_pct"] is None for row in saved["env"].values()) == 25, "negative readings scrubbed on disk")
    after, = case.call("GET", alert_path, session=owner)[1]["alerts"]
    case.check((before["id"], before["since"]) == (after["id"], after["since"]) and after["used_pct"] == 96.0,
               "retry after fsync failure keeps the single real alert, ID and start")

    pid = case.proc.pid
    stop = threading.Event()
    samples = []

    def sample():
        while not stop.is_set():
            samples.append(rss_kib(pid, "VmRSS"))
            stop.wait(.02)

    monitor = threading.Thread(target=sample, daemon=True)
    monitor.start()
    steadies = []
    started = time.monotonic()
    try:
        def exercise(operation):
            if operation % 2:
                case.check(report((operation // 2) % 50)["durability"] == "confirmed", "stress report")
            else:
                devices = case.call("GET", "/api/fleet", session=owner)[1]["devices"]
                case.check(len(devices) == 50, "stress reader never sees a partially replaced snapshot")

        with ThreadPoolExecutor(max_workers=12) as pool:
            for start in range(0, OPERATIONS, 200):
                list(pool.map(exercise, range(start, start + 200)))
                time.sleep(.1)
                steadies.append(rss_kib(pid, "VmRSS"))
    finally:
        stop.set()
        monitor.join(timeout=2)
    case.check(len(samples) > 5 and len(steadies) == 5, "RSS sampled during every window")
    peak = max(samples)
    growth = steadies[-1] - steadies[0]
    print(f"RSS KiB for {OPERATIONS} reads/writes in {time.monotonic()-started:.2f}s: "
          f"peak={peak}, process_high_water={rss_kib(pid, 'VmHWM')}, steady={steadies}, "
          f"growth={growth}, samples={len(samples)}", flush=True)
    case.check(growth <= 16 * 1024 and peak <= steadies[0] + 32 * 1024, "RSS grew beyond the isolated pressure budget")
    case.check(not list(case.state.glob(".fleet-*.tmp")), "no snapshot staging residue")


def run(bridge, seed):
    started = time.monotonic()
    print(f"Native Vessel chaos seed={seed}", flush=True)
    rng = random.Random(seed)
    with tempfile.TemporaryDirectory(prefix="vessel-chaos-", dir=None) as root:
        case = Case(bridge, Path(root))
        directory_sync_fault(case)
        make_repo(str(case.git_root), str(case.work_root), PROJECT, [("main", 1700000000)])
        shared = case.root / "shared" / PROJECT
        shared.mkdir(parents=True)
        subprocess.run([case.binary, "members", "--state", str(case.state), "add-owner", "owner", "Fixture"],
                       input=PW + "\n", env=GIT_ENV, capture_output=True, text=True, check=True, timeout=15)
        try:
            manifest_pressure(case)
            owner = case.login("owner")

            def admin(path, body):
                return case.call("POST", "/api/members/" + path, session=owner, body=body)[1]

            admin("project", {"name": PROJECT})
            sessions = {}
            for member, level in (("worker", "handback"), ("runner", "ro"), ("review-a", "ro"), ("review-b", "ro")):
                admin("add", {"id": member, "password": PW})
                admin("grant", {"member": member, "project": PROJECT, "level": level})
                sessions[member] = case.login(member)
            device = "chaos-desk"
            link = admin("link-token", {"member": "worker", "device": device})["token"]
            desktop = CleanDevice(case, "worker", device, sessions["worker"], link)
            case.group("synthetic fixture")
            for name, check in (
                ("16 simultaneous uploads with an eight-slot cap and recovery", lambda: upload_pressure(case, owner, shared)),
                ("50 same-work PoW races and two merge crashes", lambda: proof_pressure(case, owner, sessions, link, admin, rng)),
                ("50 cleanup races and SIGKILL recovery", lambda: clean_pressure(case, desktop, rng)),
                ("SQLite writer timeout and lock-release recovery", lambda: sqlite_busy_pressure(case, desktop)),
                ("50 device reports and 1000 mixed operations", lambda: fleet_pressure(case, owner, admin)),
            ):
                beginning = time.monotonic()
                check()
                case.group(f"{name} ({time.monotonic()-beginning:.2f}s)")
        finally:
            case.stop()
        print(f"Vessel chaos: seed={seed}, {case.count} checks passed in {time.monotonic()-started:.2f}s", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bridge", type=Path, required=True)
    parser.add_argument("--seed", type=int, action="append", help="repeat to run multiple independent fixtures")
    args = parser.parse_args()
    bridge = args.bridge.resolve(strict=True)
    for seed in args.seed or [20261202]:
        run(bridge, seed)


if __name__ == "__main__":
    main()
