#!/usr/bin/env python3
"""Check the B-tier templates and recover a native vessel from a frozen backup."""

import argparse
from concurrent.futures import ThreadPoolExecutor
import configparser
import hashlib
import os
from pathlib import Path
import re
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time

TEMPLATES = Path(__file__).resolve().parent
sys.path.insert(0, str(TEMPLATES.parents[1] / "rust/kernel/tests"))

from vessel_migration import Case, CleanDevice, FEEDER, GIT_ENV, POD, PW, SIGNING_KEY, make_repo, manifest_verifies

PROJECT = "recovery-fixture"
ROOT = f"/v1/projects/{PROJECT}"


def run(*command, expected=0, timeout=20):
    result = subprocess.run(command, capture_output=True, text=True, timeout=timeout)
    assert result.returncode == expected, f"{command[0]} exit {result.returncode}: {result.stderr}"
    return result.stdout


def check_templates(case):
    service, ssh_unit, disabled = [TEMPLATES / name for name in
                                  ("bridge-co.service", "sshd-bridge-co.service", "bridge-co.user.service")]
    run("systemd-analyze", "verify", "--man=no", service, ssh_unit, disabled)
    case.check(True, "systemd parsed all three unit templates")
    settings = configparser.ConfigParser(strict=False, interpolation=None)
    settings.read(service)
    values = settings["Service"]
    case.check(values["User"] == values["Group"] == "bridge-vessel" and values["UMask"] == "0077"
               and "--profile vessel" in values["ExecStart"], "systemd identity, mode and native vessel entry")
    case.check(values["ProtectHome"] == "tmpfs" and values["ProtectSystem"] == "strict"
               and values["IPAddressDeny"] == "any" and values["IPAddressAllow"] == "100.64.0.0/10",
               "systemd storage and network isolation")
    case.check(values["Restart"] == "on-failure" and values.getint("RestartSec") == 10,
               "systemd has a ten-second failure restart policy")
    nft_step = "ExecStartPre=+/usr/sbin/nft -f /etc/bridge-co/bridge-co.nft"
    case.check(all(nft_step in unit.read_text().splitlines() for unit in (service, ssh_unit)),
               "the firewall is required before either service starts")
    case.check("RefuseManualStart=yes" in disabled.read_text() and "ExecStart=/usr/bin/false" in disabled.read_text(),
               "the legacy user unit remains disabled")

    nft = TEMPLATES / "bridge-co.nft"
    run("nft", "--check", "--file", nft)
    case.check(re.search(r'meta skuid "bridge-vessel" ct state new counter reject\b', nft.read_text()) is not None,
               "nft validates the scoped new outbound connection rule")

    host_key = case.root / "ssh-fixture-key"
    run("ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", host_key)
    ssh_config = case.root / "sshd-fixture.conf"
    originals = (TEMPLATES / "sshd_config.bridge-co").read_text()
    conf = originals.replace("ListenAddress 100.x.y.z", "ListenAddress 100.64.0.9")
    conf = conf.replace("/etc/bridge-co/ssh_host_ed25519_key", str(host_key))
    ssh_config.write_text(conf)
    run("sshd", "-t", "-f", ssh_config)
    effective = set(run("sshd", "-T", "-f", ssh_config, "-C", "user=bridge-vessel,host=fixture,addr=100.64.0.1").splitlines())
    for setting in ("listenaddress 100.64.0.9:2222", "port 2222", "authenticationmethods publickey",
                    "allowusers bridge-vessel", "passwordauthentication no", "kbdinteractiveauthentication no",
                    "permitrootlogin no", "disableforwarding yes", "allowtcpforwarding no", "permittty no",
                    "permittunnel no", "permituserenvironment no", "permituserrc no"):
        case.check(setting in effective, f"effective sshd configuration: {setting}")
    case.check(not any(line.startswith("subsystem ") for line in effective), "sshd leaves sftp disabled")
    run("sh", "-n", TEMPLATES / "perm-check.sh")
    case.check(True, "permission audit shell syntax")
    return values.getint("RestartSec")


def check_key_permissions(case):
    seed = case.state / SIGNING_KEY
    check = ("sh", TEMPLATES / "perm-check.sh", "--signing-key")
    case.check("好" in run(*check, seed, "root"), "permission auditor accepts the actual seed's metadata")
    seed.chmod(0o644)
    try:
        case.check("不行" in run(*check, seed, "root", expected=1), "permission auditor rejects broad mode")
    finally:
        seed.chmod(0o600)
    case.check("不行" in run(*check, seed, "bridge-vessel", expected=1), "permission auditor rejects a different owner")
    alias = case.root / "seed-link"
    alias.symlink_to(seed)
    case.check("不行" in run(*check, alias, "root", expected=1), "permission auditor rejects a symlink")


def freeze_database(path, frozen):
    with sqlite3.connect(f"{path.as_uri()}?mode=ro", uri=True) as origin, sqlite3.connect(frozen) as archive:
        origin.backup(archive)
        assert archive.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
    frozen.chmod(0o400)
    return hashlib.sha256(frozen.read_bytes()).digest()


def bootstrap(seed):
    make_repo(str(seed.git_root), str(seed.work_root), PROJECT, [("main", 1700000000)])
    shared = seed.root / "shared" / PROJECT
    shared.mkdir(parents=True)
    (shared / "sample.txt").write_bytes(b"fixture")
    subprocess.run([seed.binary, "members", "--state", str(seed.state), "add-owner", "owner", "Fixture"],
                   input=PW + "\n", env=GIT_ENV, capture_output=True, text=True, check=True, timeout=15)
    seed.start()
    owner = seed.login("owner")

    def admin(path, body):
        return seed.call("POST", "/api/members/" + path, body=body, session=owner)[1]

    admin("project", {"name": PROJECT})
    admin("add", {"id": "outsider", "password": PW})
    outsider = seed.login("outsider")
    device = "recovery-desk"
    link = admin("link-token", {"member": "owner", "device": device})["token"]
    desktop = CleanDevice(seed, "owner", device, owner, link)
    desktop.grant_index()
    desktop.card()
    signed, = desktop.node("GET", "cards")["cards"]
    public = desktop.node("GET", "public-key")["public_key"]
    seed.check(manifest_verifies(signed, public, seed.root), "template boot produced a verifiable signed clean card")
    seed.call("POST", "/api/vessel/fleet/report", bearer=link, body={"status": "online",
              "disks": [{"id": "data", "used_pct": 96.0}]})
    alert, = seed.call("GET", "/api/vessel/alerts", session=owner)[1]["alerts"]
    ack = seed.call("POST", "/api/vessel/alerts/ack", body={"id": alert["id"]}, session=owner)[1]
    thread = seed.call("POST", ROOT + "/threads", 201, session=owner,
                       body={"title": "Recovery check", "request_id": "recovery-thread"})[1]["id"]
    check_key_permissions(seed)
    seed.group("template and signing-key validation")
    return owner, outsider, desktop, public, signed, ack, f"{ROOT}/threads/{thread}/messages"


def recover(seed, root, snapshot, expected_hash, delay, actors):
    owner, outsider, desktop, public, signed, ack, chat = actors
    root.mkdir()
    case = Case(seed.binary, root, snapshot)
    shutil.copytree(seed.state / "members", case.state / "members")
    shutil.copytree(seed.git_root, case.git_root, dirs_exist_ok=True)
    shutil.copytree(seed.root / "shared", case.root / "shared")
    # The signing seed is kept with the backup independently of SQLite.
    shutil.copy2(seed.state / SIGNING_KEY, case.state / SIGNING_KEY)
    shutil.copy2(seed.state / "fleet.json", case.state / "fleet.json")
    desktop.case = case
    case.count = case.group_start = seed.count
    try:
        case.start()
        case.call("GET", "/api/health")
        case.check(desktop.node("GET", "public-key")["public_key"] == public
                   and desktop.node("GET", "cards")["cards"] == [signed], "cold restore preserves pinned key and card")
        message = {"text": "Durable recovery fixture", "request_id": "pre-crash"}
        committed = case.call("POST", chat, 201, body=message, session=owner)[1]
        wal = case.db.with_name(case.db.name + "-wal")
        case.check(wal.is_file() and wal.stat().st_size > 0, "before SIGKILL, the real process has committed WAL records")
        first = case.proc

        def supervise():
            code = first.wait(timeout=15)
            if code == 0:
                return False
            case.stop()
            time.sleep(delay)
            case.start()
            return True

        start = time.monotonic()
        with ThreadPoolExecutor(max_workers=1) as pool:
            restart = pool.submit(supervise)
            first.kill()
            case.check(restart.result(timeout=delay + 30) and first.returncode == -9 and case.proc.pid != first.pid,
                       "on-failure supervisor restarted the real process after SIGKILL")
        case.call("GET", "/api/health")
        print(f"SIGKILL to ready {time.monotonic() - start:.2f}s (template delay {delay}s)", flush=True)

        for path in ("/api/whoami", "/api/status", "/api/busy", "/api/members", "/api/decisions",
                     "/api/fleet", "/api/vessel/alerts", POD, f"{POD}?project={PROJECT}",
                     "/api/vessel/files?project=" + PROJECT, ROOT + "/threads", ROOT + "/help"):
            case.call("GET", path, session=owner)
        case.call("GET", ROOT + "/link?wait=0", bearer=desktop.link)
        case.call("GET", ROOT + "/threads", 403, session=outsider)
        for path in ("/api/rooms", "/api/seat", "/api/live/stream"):
            case.call("GET", path, 404, session=owner)
        case.check(case.rpc("resources/list", {}, bearer=desktop.link) is not None, "MCP remains mounted")
        case.call("POST", "/v1/radar/inbox", 202, bearer=FEEDER, body={"items": [
            {"source": "trendradar", "id": "recover-dryrun", "title": "Fixture release", "summary": "Public fixture",
             "url": "https://example.com/release", "published_at": "2026-12-02T00:00:00Z"}]})
        case.check(bool(case.resource(f"vessel://radar/{PROJECT}", desktop.link)["upstream"]["ubuntu"]["feed_items"]),
                   "simulated external feeder remains read-only across project boundaries")
        case.check(case.call("POST", "/api/vessel/alerts/ack", session=owner, body={"id": ack["id"]})[1] == ack,
                   "restored acknowledgement stays idempotent")
        case.check(case.call("GET", chat, session=owner)[1] == [committed], "the acknowledged WAL commit survived with no duplicate")
        case.check(desktop.node("GET", "public-key")["public_key"] == public
                   and desktop.node("GET", "cards")["cards"] == [signed], "fresh process signs the restored card identically")
        desktop.node("POST", "claim", body=desktop.signed(signed, "claim"))
        desktop.node("POST", "receipt", body=desktop.signed(signed, "receipt", "declined"))
        with sqlite3.connect(case.db) as db:
            case.check(db.execute("PRAGMA integrity_check").fetchall() == [("ok",)], "post-crash database integrity")
        case.check(hashlib.sha256(snapshot.read_bytes()).digest() == expected_hash, "the frozen backup was never modified")
        case.group("cold restore, automatic restart, B-tier APIs and inverse isolation")
        return case.count
    finally:
        case.stop()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bridge", required=True, type=Path)
    parser.add_argument("--source", type=Path)
    args = parser.parse_args()
    outside = os.environ.get("VESSEL_DRYRUN_OUTER_NET")
    if outside is None:
        command = ["bash", str(TEMPLATES / "vessel-deploy-dryrun.sh"), "--bridge", str(args.bridge)]
        if args.source is not None:
            command.extend(("--source", str(args.source)))
        os.execvp(command[0], command)
    assert os.readlink("/proc/self/ns/net") != outside, "dry run needs a separate network namespace"
    started = time.monotonic()
    with tempfile.TemporaryDirectory(prefix="vessel-install-", dir=None) as name:
        root = Path(name)
        seed_root = root / "seed"
        seed_root.mkdir()
        source_hash = hashlib.sha256(args.source.read_bytes()).digest() if args.source else None
        seed = Case(args.bridge, seed_root, args.source)
        delay = check_templates(seed)
        try:
            actors = bootstrap(seed)
        finally:
            seed.stop()
        frozen = root / "vessel-frozen.db"
        frozen_hash = freeze_database(seed.db, frozen)
        total = recover(seed, root / "cold", frozen, frozen_hash, delay, actors)
        if args.source:
            assert hashlib.sha256(args.source.read_bytes()).digest() == source_hash
            total += 1
        print(f"Vessel deployment dry run: {total} checks passed in {time.monotonic() - started:.2f}s")


if __name__ == "__main__":
    main()
