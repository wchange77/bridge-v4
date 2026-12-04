#!/usr/bin/env python3
"""Exercise one real Vessel listener on a throwaway copy of the 8092 migration."""

import argparse
from concurrent.futures import ThreadPoolExecutor, TimeoutError
import fcntl
import hashlib
import http.client
import json
import os
from pathlib import Path
import re
import shutil
import sqlite3
import stat
import subprocess
import sys
import tempfile
import threading
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "tools"))
from test_company import FEEDER, GIT_ENV, PW, git, make_repo

MOCK_REPLY = "Use one additional regression check for the fixture."
POD = "/api/vessel/pod"
CLEAN = "/api/vessel/clean"
SIGNING_KEY = "clean-manifest.ed25519"


class Case:
    def __init__(self, binary, directory, source=None, *, paths=("state", "git", "shared"), legacy_config=True):
        self.binary = str(binary)
        self.root = directory
        self.app = directory / "app"
        self.app.mkdir()
        self.state, self.git_root, self.shared_root = (directory / path for path in paths)
        self.state.mkdir(mode=0o700, parents=True)
        self.db = self.state / "vessel.db"
        if source is not None:
            shutil.copyfile(source, self.db)
        self.git_root.mkdir(mode=0o700, parents=True)
        self.work_root = directory / "work"
        if legacy_config:
            (self.app / "config.json").write_text(json.dumps({
                "bind": "127.0.0.1",
                "members_git_root": str(self.git_root),
                "vessel_shared_root": str(self.shared_root),
                "vessel_radar_token_sha256": hashlib.sha256(FEEDER.encode()).hexdigest(),
                "vessel_test_deepseek_reply": MOCK_REPLY,
                # These cases count member devices exactly; the vessel's own machine is covered by the selftest.
                "vessel_host_health": False,
            }))
        self.env = GIT_ENV.copy()
        self.count = 0
        self.count_lock = threading.Lock()
        self.group_start = 0
        self.proc = None

    def check(self, condition, failure):
        if not condition:
            raise AssertionError(failure)
        with self.count_lock:
            self.count += 1

    def group(self, description):
        print(f"{description}: {self.count - self.group_start} checks passed", flush=True)
        self.group_start = self.count

    def start(self):
        self.log = (self.root / "listener.log").open("wb")
        self.proc = subprocess.Popen([
            self.binary, "--app", str(self.app), "--profile", "vessel", "--state", str(self.state), "--port", "0",
        ], env=self.env, stdout=self.log, stderr=self.log)
        deadline = time.monotonic() + 25
        while time.monotonic() < deadline:
            log = (self.root / "listener.log").read_text()
            match = re.search(r"http://127\.0\.0\.1:(\d+)", log)
            if match:
                self.port = int(match[1])
                return
            if self.proc.poll() is not None:
                raise AssertionError(f"isolated Vessel exited before opening its listener: {log[-2000:]}")
            time.sleep(0.05)
        tail = (self.root / "listener.log").read_text()[-2000:]
        raise AssertionError(f"isolated Vessel start timed out: {tail}")

    def stop(self):
        if self.proc is not None:
            if self.proc.poll() is None:
                self.proc.terminate()
                try:
                    self.proc.wait(5)
                except subprocess.TimeoutExpired:
                    self.proc.kill()
                    self.proc.wait(5)
            self.proc = None
            self.log.close()

    def request(self, method, path, *, body=None, session=None, bearer=None, headers=None, sent=None, timeout=10):
        request = {"Content-Type": "application/json", "X-Bridge": "1", **(headers or {})}
        if session:
            request["Cookie"] = session
        if bearer:
            request["Authorization"] = f"Bearer {bearer}"
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=timeout)
        try:
            conn.request(method, path, None if body is None else json.dumps(body).encode(), request)
            if sent is not None:
                sent.set()
            response = conn.getresponse()
            payload = response.read()
            return response.status, response.headers, payload
        finally:
            conn.close()

    def call(self, method, path, expected=200, **kwargs):
        status, headers, payload = self.request(method, path, **kwargs)
        self.check(status == expected, f"{method} {path}: expected {expected}, got {status}")
        return headers, json.loads(payload) if payload else None

    def login(self, member):
        headers, _ = self.call("POST", "/api/login", body={"member": member, "password": PW})
        return headers["Set-Cookie"].split(";", 1)[0]

    def rpc(self, method, params, *, session=None, bearer=None, expected=200):
        _, result = self.call("POST", "/mcp", expected, session=session, bearer=bearer,
                              body={"jsonrpc": "2.0", "id": 1, "method": method, "params": params})
        return result.get("result")

    def resource(self, uri, bearer):
        result = self.rpc("resources/read", {"uri": uri}, bearer=bearer)
        return json.loads(result["contents"][0]["text"])


class CleanDevice:
    """Test-only desktop identity. OpenSSL signs with a newly generated fixture key."""
    def __init__(self, case, member, device, session, link):
        self.case, self.member, self.device = case, member, device
        self.session, self.link = session, link
        self.root = case.root / f"clean-{device}"
        self.root.mkdir(mode=0o700)
        self.key = self.root / "test-signer.der"
        self.openssl("genpkey", "-algorithm", "ED25519", "-outform", "DER", "-out", str(self.key))
        public = self.openssl("pkey", "-inform", "DER", "-in", str(self.key), "-pubout", "-outform", "DER")
        self.public = public[-32:].hex()
        self.path = str(self.root / "source.txt")
        Path(self.path).write_bytes(b"fixture")
        self.row = {"path": self.path, "size": 7, "mtime": 1, "blake2b": hashlib.blake2b(b"fixture").hexdigest()}

    @staticmethod
    def openssl(*args):
        return subprocess.check_output(["openssl", *args], timeout=10, stderr=subprocess.PIPE)

    def sign(self, message):
        with tempfile.NamedTemporaryFile(dir=self.root) as payload:
            payload.write(message.encode())
            payload.flush()
            return self.openssl("pkeyutl", "-sign", "-rawin", "-keyform", "DER", "-inkey",
                                str(self.key), "-in", payload.name).hex()

    def node(self, method, route, expected=200, **kwargs):
        return self.case.call(method, CLEAN + "/" + route, expected, bearer=self.link, **kwargs)[1]

    def grant_index(self):
        version = self.node("GET", "grant")["version"]
        roots = [str(self.root)]
        data = json.dumps([self.member, self.device, version, roots], ensure_ascii=False, separators=(",", ":"))
        grant = self.node("POST", "grant", body={"version": version, "roots": roots, "public_key": self.public,
                                              "signature": self.sign("vessel-clean-grant-v1\n" + data)})
        self.node("POST", "index", body={"generation": grant["generation"], "rows": [self.row]})
        return grant["generation"]

    def card(self):
        body = {"action": "trash", "items": [{"path": self.path}]}
        return self.case.call("POST", CLEAN + "/request?device=" + self.device, 201, session=self.session, body=body)[1]

    def signed(self, card, purpose, decision=None):
        cid, digest, generation = card["id"], card["blake2b"], card["manifest"]["generation"]
        message = f"vessel-clean-{purpose}-v1\n{self.member}\n{self.device}\n{cid}\n{generation}\n{digest}\n"
        body = {"id": cid, "blake2b": digest, "generation": generation}
        if decision is not None:
            body["decision"] = decision
            message += decision + "\n"
        return {**body, "signature": self.sign(message)}


def manifest_verifies(card, public, temporary):
    digest = hashlib.blake2b(card["manifest_json"].encode()).hexdigest()
    signature = card["manifest_signature"]
    if (digest != card["blake2b"] or json.loads(card["manifest_json"]) != card["manifest"]
            or not re.fullmatch(r"[0-9a-f]{128}", signature)):
        return False
    with tempfile.TemporaryDirectory(dir=temporary, prefix="manifest-verify-") as root:
        path = Path(root)
        (path / "public.der").write_bytes(bytes.fromhex("302a300506032b6570032100" + public))
        (path / "message").write_bytes(f"vessel-clean-manifest-v1\n{digest}\n".encode())
        (path / "signature").write_bytes(bytes.fromhex(signature))
        return subprocess.run(["openssl", "pkeyutl", "-verify", "-pubin", "-rawin", "-keyform", "DER",
                               "-inkey", str(path / "public.der"), "-in", str(path / "message"),
                               "-sigfile", str(path / "signature")], timeout=10, capture_output=True).returncode == 0


def check_signed_manifest(case, owner, desktop):
    public_route = CLEAN + "/public-key"
    case.call("GET", public_route, 401)
    case.call("POST", public_route, 404, session=owner, body={})
    public = case.call("GET", public_route, session=owner)[1]["public_key"]
    case.check(re.fullmatch(r"[0-9a-f]{64}", public) is not None, "only the raw public key is exposed")
    case.check(desktop.node("GET", "public-key")["public_key"] == public, "desktop can read the same public key")
    printed = subprocess.check_output([case.binary, "ops", "clean-public-key", "--state", str(case.state)],
                                      text=True, timeout=10, env=GIT_ENV)
    case.check(printed == public + "\n", "read-only CLI and API agree on the public key")
    meta = (case.state / SIGNING_KEY).lstat()
    case.check(stat.S_ISREG(meta.st_mode) and stat.S_IMODE(meta.st_mode) == 0o600 and meta.st_size == 32,
               "persistent seed is exactly 32 bytes in a private regular file")
    desktop.grant_index()
    card = desktop.card()
    offered, = desktop.node("GET", "cards")["cards"]
    case.check(offered["id"] == card["id"] and manifest_verifies(offered, public, case.root), "OpenSSL verifies the signed manifest")
    edited = {**offered["manifest"], "action": "move"}
    text = json.dumps(edited, separators=(",", ":"))
    tampered = {**offered, "manifest": edited, "manifest_json": text}
    case.check(not manifest_verifies(tampered, public, case.root), "changing exact manifest bytes breaks the digest")
    tampered["blake2b"] = hashlib.blake2b(text.encode()).hexdigest()
    case.check(not manifest_verifies(tampered, public, case.root), "rehashing tampered content cannot reuse the signature")
    case.check(not manifest_verifies(offered, desktop.public, case.root), "a different Ed25519 key cannot validate the manifest")
    claim = desktop.signed(card, "claim")
    desktop.node("POST", "claim", 403, body={**claim, "blake2b": tampered["blake2b"]})
    desktop.node("POST", "claim", 403, body={**claim, "signature": offered["manifest_signature"]})
    desktop.node("POST", "claim", body=claim)
    desktop.node("POST", "claim", 409, body=claim)
    desktop.node("POST", "receipt", body=desktop.signed(card, "receipt", "declined"))
    latest = desktop.card()
    next_offer, = desktop.node("GET", "cards")["cards"]
    case.check(next_offer["id"] == latest["id"] and manifest_verifies(next_offer, public, case.root), "new card has a fresh valid signature")
    case.check(not manifest_verifies({**next_offer, "manifest_signature": offered["manifest_signature"]}, public, case.root),
               "the old signature cannot replay on a different card")
    return public, next_offer


def kb_rows(db, project):
    sections = list(db.execute(
        "SELECT id,path,ordinal,trail,body,vector FROM kb_sections WHERE project_id=? ORDER BY id", (project,)))
    fts = list(db.execute("SELECT rowid,headings,body FROM kb_fts WHERE scope=? ORDER BY rowid",
                          (hashlib.sha256(project.encode()).hexdigest(),)))
    return sections, fts


def check_kb_mapping(case, db, original):
    for project, rows in original.items():
        case.check(kb_rows(db, f"8092-{project}") == rows, f"KB and FTS rows match for project {project}")
        case.check(kb_rows(db, project) == ([], []), f"old KB and FTS scopes cleared for project {project}")


def lose_during_return(case, path, proof, link, change):
    sent = threading.Event()
    with ThreadPoolExecutor(max_workers=1) as pool:
        with (case.state / "members" / ".lock").open("rb") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            pending = pool.submit(case.call, "POST", path, 403, body=proof, bearer=link, sent=sent)
            case.check(sent.wait(timeout=3), "concurrent return request sent")
            try:
                pending.result(timeout=0.2)
            except TimeoutError:
                pass
            else:
                raise AssertionError("return did not wait for the member lock")
            change()
        pending.result()


def check_task_version_race(case, path, proof, link, project, work, git_lock):
    keys = (project, work)
    query = "UPDATE vessel_pod_tasks SET document=? WHERE project=? AND work_id=?"
    with ThreadPoolExecutor(max_workers=1) as pool, sqlite3.connect(case.db) as db:
        db.execute("BEGIN IMMEDIATE")
        original, = db.execute("SELECT document FROM vessel_pod_tasks WHERE project=? AND work_id=?", keys).fetchone()
        doc = json.loads(original)
        doc["title"] += " revised"
        db.execute(query, (json.dumps(doc), *keys))
        pending = pool.submit(case.call, "POST", path, 409, body=proof, bearer=link)
        deadline = time.monotonic() + 3
        while not git_lock.exists() and not pending.done() and time.monotonic() < deadline:
            time.sleep(0.005)
        case.check(git_lock.exists(), "Git HEAD is pinned before the receipt transaction can begin")
        db.commit()
        pending.result()
        db.execute(query, (original, *keys))


def run(case):
    # Read only bounded facts from the copied original. API assertions below are separate.
    with sqlite3.connect(case.db) as source:
        ids = [r[0] for r in source.execute("SELECT project_id FROM vessel_pods ORDER BY project_id")]
        kb_scope = source.execute("SELECT project_id FROM kb_sections WHERE project_id <> '8092-guides' "
                                  "GROUP BY 1 ORDER BY count(*) DESC, 1 LIMIT 1").fetchone()[0]
        case.check(len(ids) == 10 and all(p.isascii() and p.isdigit() for p in ids), "expected ten migrated projects")
        case.check(source.execute("SELECT count(*) FROM vessel_task_board").fetchone()[0] == 6, "expected six legacy tasks")
        case.check(source.execute("SELECT count(*) FROM vessel_ecc_registry").fetchone()[0] == 250, "expected 250 public Skill records")
        original_kb = {project: kb_rows(source, project) for project in ids}
    selected = f"8092-{kb_scope}"
    display_ids = {f"8092-{v}" for v in ids}
    other = sorted(display_ids - {selected})[0]
    repo = "fixture-harbour"
    make_repo(str(case.git_root), str(case.work_root), repo, [("main", 1700000000)])
    subprocess.run([case.binary, "members", "--state", str(case.state), "add-owner", "owner", "Fixture"],
                   input=PW + "\n", env=GIT_ENV, capture_output=True, text=True, check=True, timeout=15)
    fleet_path = case.state / "fleet.json"
    private_mount = "/home/fixture/legacy-private/volume"
    fleet_path.write_text(json.dumps({
        "machines": [{"name": "fixture-mac", "reachable": True, "ip": "192.0.2.55"}],
        "env": {"fixture-mac": {"path": private_mount, "disks": [
            {"mount": private_mount, "used_pct": -52.9, "used": 529, "total": 1000, "free": 471},
        ]}},
    }))
    case.start()
    case.call("GET", "/api/health")
    owner = case.login("owner")

    def admin(path, body):
        return case.call("POST", "/api/members/" + path, body=body, session=owner)[1]

    people = ("worker", "runner", "review-a", "review-b", "outsider")
    for member in people:
        admin("add", {"id": member, "password": PW})
    sessions = {member: case.login(member) for member in people}
    for project in sorted(display_ids | {"8092-guides"}):
        admin("project", {"name": project, **({"repo": repo} if project == selected else {})})
    for member in people[:-1]:
        admin("grant", {"member": member, "project": selected, "level": "handback" if member == "worker" else "ro"})
    admin("grant", {"member": "worker", "project": "8092-guides", "level": "ro"})
    link = admin("link-token", {"member": "worker", "device": "fixture-desk"})["token"]
    case.group("source and one process setup")
    desktop = CleanDevice(case, "worker", "fixture-desk", sessions["worker"], link)
    clean_public, clean_card = check_signed_manifest(case, owner, desktop)
    case.group("Ed25519 manifest, key pin and claim replay")

    legacy = case.call("GET", "/api/fleet", session=owner)[1]["devices"]
    disk = {"mount": "disk-1", "status": "unknown", "used_pct": None, "used": 529, "total": 1000, "free": 471}
    case.check(legacy[0]["name"] == "fixture-mac" and legacy[0]["disks"] == [disk],
               "legacy negative disk stays unknown without exposing the mount")
    saved = fleet_path.read_text()
    case.check(json.loads(saved)["env"]["fixture-mac"]["disks"] == [disk]
               and all(s not in saved for s in (private_mount, "192.0.2.55", "-52.9")),
               "scrubbed legacy snapshot was written to disk")
    case.stop()
    case.start()
    case.check(desktop.node("GET", "public-key")["public_key"] == clean_public
               and desktop.node("GET", "cards")["cards"] == [clean_card],
               "restart preserves the pinned public key and pending manifest signature")
    case.check(case.call("GET", "/api/fleet", session=owner)[1]["devices"] == legacy
               and fleet_path.read_text() == saved, "restart preserves the scrubbed legacy snapshot")
    report = "/api/vessel/fleet/report"
    row = {"id": "data", "mount": "/Volumes/store", "used_pct": -53.7, "used": 537, "total": 1000}
    case.call("POST", report, body={"status": "online", "disks": [row]}, bearer=link)
    visible = case.call("GET", "/api/fleet", session=owner)[1]["devices"][0]["disks"][0]
    case.check(visible["used_pct"] is None and visible["status"] == "unknown" and visible["mount"] == "data", "negative disk read")
    case.check(case.call("GET", "/api/vessel/alerts", session=owner)[1]["alerts"] == [], "negative disk cannot alert")
    row["used_pct"] = 96.0
    case.call("POST", report, body={"status": "online", "disks": [row]}, bearer=link)
    card = case.call("GET", "/api/vessel/alerts", session=owner)[1]["alerts"][0]
    case.check((card["kind"], card["level"], card["used_pct"]) == ("disk", "critical", 96.0), "positive disk threshold")
    ack = case.call("POST", "/api/vessel/alerts/ack", body={"id": card["id"]}, session=owner)[1]
    case.check(ack["state"] == "acknowledged", "alert acknowledgement")
    case.group("fleet reporting and alerts")

    listing = case.call("GET", POD, session=owner)[1]
    migrated = listing["migration"]
    case.check({p["project_id"] for p in migrated["projects"]} == display_ids, "real project catalog")
    case.check(len(migrated["unassigned_tasks"]) == 6, "all six real tasks are shown to the owner")
    worker_list = case.call("GET", POD, session=sessions["worker"])[1]["migration"]
    case.check([p["project_id"] for p in worker_list["projects"]] == [selected]
               and "unassigned_tasks" not in worker_list, "shared ACL for migrated rows")
    case.check(case.call("GET", f"{POD}?project={selected}", session=sessions["worker"])[1]["migration"]["source_project_id"]
               == kb_scope, "migrated project has the original source identifier")
    with sqlite3.connect(case.db) as db:
        check_kb_mapping(case, db, original_kb)
    case.group("migrated project and task projections")

    tree = case.resource(f"vessel://kb/{selected}", link)
    case.check(tree["mode"] == "page-tree" and bool(tree["hits"]), "mapped project headings")
    search = case.rpc("tools/call", {"name": "search_kb", "arguments": {"project_id": "8092-guides", "query": "验收"}}, bearer=link)
    case.check(bool(search["structuredContent"]["hits"]), "real migrated guides are searchable")
    skills = case.resource("vessel://skills/8092-guides/migrated-catalog", link)["entries"]
    case.check(len(skills) == 250 and all(r["license"] == "MIT" for r in skills), "all 250 public Skill entries via MCP")
    brief = {"source": "trendradar", "id": "wire-e2e", "title": "Public fixture release", "summary": "Release note",
             "url": "https://example.com/release", "published_at": "2026-12-01T12:00:00Z"}
    case.call("POST", "/v1/radar/inbox", 202, body={"items": [brief]}, bearer=FEEDER)
    radar = case.resource(f"vessel://radar/{selected}", link)["upstream"]["ubuntu"]["feed_items"]
    case.check(len(radar) == 1 and radar[0]["title"] == brief["title"], "inbound radar brief through the same listener")
    case.group("MCP knowledge, Skill catalog and radar")

    root = f"/v1/projects/{selected}"
    thread = case.call("POST", root + "/threads", 201, session=owner,
                       body={"title": "Harbour fixture thread", "request_id": "thread-wire-e2e"})[1]["id"]
    thread_path = f"{root}/threads/{thread}"
    message = case.call("POST", thread_path + "/messages", 201, session=owner,
                        body={"text": "@bot Suggest a regression check.", "request_id": "post-wire-e2e"})[1]
    answer = case.call("POST", thread_path + "/bot", session=owner,
                       body={"message_id": message["id"], "provider": "deepseek"})[1]
    case.check(answer["kind"] == "bot" and answer["text"] == MOCK_REPLY, "embedded mock DeepSeek returned by the server")

    command = ["git", "diff", "--check", "HEAD^", "HEAD"]
    draft = {"title": "Wire acceptance", "worker": "worker", "tester": "runner", "command": command,
             "paths": ["notes.txt"], "max_files": 1, "reviewers": [
                 {"member": "review-a", "provider": "openai"}, {"member": "review-b", "provider": "google"}]}
    task = case.call("POST", f"{POD}/task?project={selected}", 201, session=owner, body=draft)[1]
    work_id = task["work_id"]
    help_draft = {"work_id": work_id, "repo": repo, "branch": task["source_ref"].removeprefix("refs/heads/"),
                  "goal": "Add one fixture note", "prompt": "Write one line.", "criteria": command,
                  "to_member": "worker"}
    case.call("POST", root + "/help", 403, body=help_draft, bearer=link, session=owner)
    case.call("POST", thread_path + "/help", 403, body=help_draft, bearer=link, session=owner)
    case.call("POST", thread_path + "/help", 403, body=help_draft, session=owner,
              headers={"Authorization": "malformed"})
    offered = case.call("POST", thread_path + "/help", 201, session=owner, body=help_draft)[1]
    case.check(offered["card_type"] == "vessel-help" and offered["status"] == "offered", "help offer")
    worker_token = admin("token", {"member": "worker"})["token"]
    for scoped_token in (link, worker_token):
        case.check(case.call("GET", root + "/help", bearer=scoped_token)[1][0]["work_id"] == work_id,
                   "member and link token can read their own help inbox")
    events = case.call("GET", root + "/link?wait=0", bearer=link)[1]
    case.check(any(e["kind"] == "help-offered" and e["reference"] == work_id for e in events), "desktop received its work")
    help_path = f"{root}/help/{work_id}"
    case.call("POST", help_path + "/accept", 403, body={}, session=sessions["worker"])
    case.check(case.call("POST", help_path + "/accept", body={}, bearer=link)[1]["status"] == "accepted", "desktop accepted work")
    launch = {"launch_key": "fixture-launch-retry"}
    case.call("POST", help_path + "/launch", 403, body=launch, session=sessions["worker"])
    granted = case.call("POST", help_path + "/launch", body=launch, bearer=link)[1]
    case.check(granted["work_id"] == work_id, "desktop authorized for one local launch")
    case.check(case.call("POST", help_path + "/launch", body=launch, bearer=link)[1] == granted,
               "lost launch reply can be replayed with the same key")
    case.call("POST", help_path + "/launch", 409, body={"launch_key": "different"}, bearer=link)

    work = case.work_root / repo
    (work / "notes.txt").write_text("Fixture evidence\n")
    git("-C", str(work), "add", "notes.txt")
    git("-C", str(work), "commit", "-m", "First fixture note")
    git("-C", str(work), "push", str(case.git_root / (repo + ".git")), "HEAD:" + task["source_ref"])
    head = subprocess.check_output(["git", "-C", str(work), "rev-parse", "HEAD"], env=GIT_ENV, text=True).strip()
    proof = {"base_sha": task["base_sha"], "head_sha": head, "test_exit_code": 0, "review": "pass",
             "diff_stat": [{"path": "notes.txt", "insertions": 1, "deletions": 0}], "summary": "Fixture verification complete."}
    evidence_path = f"{POD}/evidence?project={selected}"

    def evidence(actor, kind, **fields):
        case.call("POST", evidence_path, session=sessions[actor],
                  body={"type": kind, "work_id": work_id, "head_sha": head, **fields})

    evidence("worker", "handback")
    case.call("POST", help_path + "/return", 403, body=proof, bearer=link)
    result = subprocess.run(command, cwd=work, env=GIT_ENV, capture_output=True, check=True, timeout=10)
    evidence("runner", "test", exit_code=result.returncode,
             command_sha256=hashlib.sha256(json.dumps(command, separators=(",", ":")).encode()).hexdigest(),
             output_sha256=hashlib.sha256(result.stdout + result.stderr).hexdigest())
    evidence("review-a", "review", verdict="pass", report_sha256=hashlib.sha256(b"fixture audit A").hexdigest())
    case.call("POST", help_path + "/return", 403, body=proof, bearer=link)
    evidence("review-b", "review", verdict="pass", report_sha256=hashlib.sha256(b"fixture audit B").hexdigest())
    false_diff = {**proof, "diff_stat": [{"path": "notes.txt", "insertions": 2, "deletions": 0}]}
    case.call("POST", help_path + "/return", 403, body=false_diff, bearer=link)

    def revoke_runner():
        # The isolated fixture holds the registry write lock while simulating a winning admin update.
        registry = case.state / "members" / "members.json"
        data = json.loads(registry.read_text())
        del data["grants"]["runner"][selected]
        replacement = registry.with_suffix(".fixture-next")
        replacement.write_text(json.dumps(data))
        replacement.chmod(0o600)
        replacement.replace(registry)

    def no_receipts():
        rows = case.call("GET", thread_path + "/messages", session=owner)[1]
        case.check(all(row["kind"] != "receipt" for row in rows), "failed proof left no receipt")

    handback = help_path + "/return"
    lose_during_return(case, handback, proof, link, revoke_runner)
    no_receipts()
    admin("grant", {"member": "runner", "project": selected, "level": "ro"})
    git_dir = case.git_root / (repo + ".git")
    source_ref = task["source_ref"]
    lose_during_return(case, handback, proof, link,
                       lambda: git("--git-dir", str(git_dir), "update-ref", source_ref, task["base_sha"], head))
    no_receipts()
    git("--git-dir", str(git_dir), "update-ref", source_ref, head, task["base_sha"])
    check_task_version_race(case, handback, proof, link, selected, work_id, git_dir / (source_ref + ".lock"))
    no_receipts()

    case.check(case.call("POST", help_path + "/return", body=proof, bearer=link)[1]["status"] == "returned", "native four-check proof accepted")
    case.call("POST", help_path + "/return", body=proof, bearer=link)
    case.call("POST", help_path + "/launch", 409, body=launch, bearer=link)
    messages = case.call("GET", thread_path + "/messages", session=owner)[1]
    receipts = [m["text"] for m in messages if m["kind"] == "receipt"]
    case.check(receipts == [f"{work_id} · 验收通过"], "one receipt with only the public work ID and verdict")
    merge_path = f"{POD}/merge?project={selected}"
    merge_request = {"work_id": work_id, "head_sha": head}
    case.check(case.call("POST", merge_path, body=merge_request, session=owner)[1]["merged_sha"] == head,
               "verified work recorded durably in Git")
    git("-C", str(work), "commit", "--allow-empty", "-m", "Advanced fixture handback")
    git("-C", str(work), "push", str(case.git_root / (repo + ".git")), "HEAD:" + task["source_ref"])
    later = subprocess.check_output(["git", "-C", str(work), "rev-parse", "HEAD"], env=GIT_ENV, text=True).strip()
    case.group("chat, mock DeepSeek, desktop handback and proof")

    case.call("GET", f"{POD}?project={selected}", 403, session=sessions["outsider"])
    case.call("GET", f"/v1/projects/{other}/threads", 403, session=sessions["worker"])
    case.rpc("resources/read", {"uri": f"vessel://kb/{other}"}, bearer=link, expected=403)
    for path in ("/api/rooms", "/api/live/stream", "/api/seat"):
        case.call("GET", path, 404, session=owner)
    case.check(case.proc.poll() is None, "same server process stayed active")
    with sqlite3.connect(case.db) as db:
        settings = (db.execute("SELECT count(*) FROM kb_sections").fetchone()[0],
                    db.execute("SELECT count(*) FROM vessel_fleet_acks").fetchone()[0],
                    db.execute("SELECT status FROM help_cards WHERE project_id=? AND work_id=?", (selected, work_id)).fetchone()[0])
        case.check(settings == (2093, 1, "returned"), "archive and live tables share the same SQLite file")
        db.execute("UPDATE chat_messages SET text=? WHERE project_id=? AND kind='receipt'",
                   (f"{work_id} 已交回：旧记录\n提交 {head} · 验收通过", selected))
    case.group("cross-project, personal routes and shared SQLite")

    case.stop()
    case.start()
    status = case.call("GET", "/api/vessel/alerts", session=owner)[1]["alerts"][0]
    case.check(status["id"] == card["id"] and status["acknowledged_at"] == ack["acknowledged_at"],
               "the original acknowledgement survived restart")
    time.sleep(max(0.0, ack["acknowledged_at"] + 1 - time.time()))
    replay = case.call("POST", "/api/vessel/alerts/ack", body={"id": card["id"]}, session=owner)[1]
    case.check(replay == ack, "ACK replay after restart returns the original timestamp")
    case.check(case.call("GET", "/api/fleet", session=owner)[1]["devices"][0]["disks"][0]["used_pct"] == 96.0,
               "the accepted fleet snapshot survived restart")
    case.check(bool(case.resource(f"vessel://kb/{selected}", link)["hits"]), "migrated KB survived idempotent startup")
    resumed = case.call("GET", thread_path + "/messages", session=owner)[1]
    case.check([m["text"] for m in resumed if m["kind"] == "receipt"] == [f"{work_id} · 验收通过"],
               "old receipts expose only the public fields after restart")
    case.check(case.call("POST", merge_path, body=merge_request, session=owner)[1]["merged_sha"] == head,
               "restart retries return the recorded merge even after handback advanced")
    case.call("POST", merge_path, 409, body={**merge_request, "head_sha": later}, session=owner)
    with sqlite3.connect(case.db) as db:
        case.check(db.execute("PRAGMA quick_check").fetchone() == ("ok",), "SQLite is consistent after restart")
        ack_rows = db.execute("SELECT acknowledged_at FROM vessel_fleet_acks WHERE id=?", (card["id"],)).fetchall()
        case.check(ack_rows == [(ack["acknowledged_at"],)], "ACK replay keeps one SQLite row with the original timestamp")
        check_kb_mapping(case, db, original_kb)
    case.group("restart persistence and idempotent archive projection")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bridge", required=True, type=Path)
    parser.add_argument("--source", required=True, type=Path)
    args = parser.parse_args()
    source = args.source.resolve(strict=True)
    wal = source.with_name(source.name + "-wal")
    if wal.is_file() and wal.stat().st_size:
        raise SystemExit("source has a live WAL, supply a stable migration snapshot")
    before = hashlib.sha256(source.read_bytes()).digest()
    with tempfile.TemporaryDirectory(prefix="bridge-live-migration-", dir=None) as tmp:
        case = Case(args.bridge.resolve(strict=True), Path(tmp), source)
        try:
            run(case)
        finally:
            case.stop()
            case.check(hashlib.sha256(source.read_bytes()).digest() == before, "source snapshot changed")
        case.group("read-only migration source")
        print(f"Vessel migration E2E: {case.count} checks passed")


if __name__ == "__main__":
    main()
