#!/usr/bin/env python3
"""Measure eight simultaneous shared-file streams against a synthetic Vessel."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from hashlib import sha256, shake_256
from http.client import HTTPConnection
import json
from pathlib import Path
import subprocess
import tempfile
from threading import Barrier
import time
from urllib.parse import urlencode

from vessel_chaos import rss_kib, until
from vessel_migration import Case, GIT_ENV, PW

PROJECT = "files-fixture"
STREAMS = 8
CHUNK = 256 * 1024
SIZE = 32 * 1024 * 1024
MAX_BYTES = 2 * 1024**3


def route(name, **opts):
    return "/api/vessel/files?" + urlencode({"project": PROJECT, "path": name, **opts})


def measure(case, owner, shared):
    headers = {"Cookie": owner, "X-Bridge": "1"}
    names = [f"payload-{i}.bin" for i in range(STREAMS)]
    blocks = [shake_256(name.encode()).digest(CHUNK - 4) for name in names]

    def chunks(i):
        for seq in range(SIZE // CHUNK):
            yield seq.to_bytes(4, "big") + blocks[i]

    def digests(i):
        digest = sha256()
        for chunk in chunks(i):
            digest.update(chunk)
        return digest.hexdigest()

    with ThreadPoolExecutor(max_workers=STREAMS) as workers:
        expected = list(workers.map(digests, range(STREAMS)))
        before = rss_kib(case.proc.pid, "VmRSS")

        def simultaneous(action):
            gate = Barrier(STREAMS, timeout=20)

            def run(i):
                gate.wait()
                return action(i)

            start = time.perf_counter()
            results = list(workers.map(run, range(STREAMS)))
            return time.perf_counter() - start, results

        def upload(i):
            with closing(HTTPConnection("127.0.0.1", case.port, timeout=60)) as conn:
                conn.request("PUT", route(names[i]), chunks(i), headers, encode_chunked=True)
                response = conn.getresponse()
                payload = json.loads(response.read())
                assert response.status == 201 and payload["size"] == SIZE, (response.status, payload)

        def download(i):
            digest = sha256()
            with closing(HTTPConnection("127.0.0.1", case.port, timeout=60)) as conn:
                conn.request("GET", route(names[i], download="1"), headers=headers)
                response = conn.getresponse()
                assert response.status == 200 and int(response.getheader("Content-Length")) == SIZE
                while data := response.read(CHUNK):
                    digest.update(data)
            assert digest.hexdigest() == expected[i], names[i]

        put_time, _ = simultaneous(upload)
        get_time, _ = simultaneous(download)

        def archive_and_restore(i):
            destination = shared / names[i]
            record = case.call("DELETE", route(names[i]), session=owner, timeout=30)[1]["trash"]
            payload = shared / record["payload"]
            assert payload.is_relative_to(shared / "_dup_待删除")
            assert json.loads(payload.with_name("manifest.json").read_text()) == record
            assert record["path"] == names[i] and record["size"] == SIZE
            assert record["recover_until"] - record["created_at"] == 30 * 86_400
            assert payload.stat().st_dev == shared.stat().st_dev
            assert not destination.exists()
            if i == 0:
                destination.write_bytes(b"new fixture")
                skipped = subprocess.run(["mv", "-nT", payload, destination], capture_output=True, timeout=10)
                assert skipped.returncode in (0, 1), skipped.stderr
                assert destination.read_bytes() == b"new fixture" and payload.is_file()
                destination.rename(shared / "collision-fixture")
            subprocess.run(["mv", "-nT", payload, destination], check=True, timeout=10)
            assert not payload.exists()

        restore_time, _ = simultaneous(archive_and_restore)
        simultaneous(download)

        def stages():
            return list(shared.glob(".vessel-upload-*"))

        def abort_upload(i):
            with closing(HTTPConnection("127.0.0.1", case.port, timeout=15)) as conn:
                conn.putrequest("PUT", route(f"aborted-{i}"))
                for header, value in headers.items():
                    conn.putheader(header, value)
                conn.putheader("Transfer-Encoding", "chunked")
                chunk = next(chunks(i))
                conn.endheaders(f"{len(chunk):x}\r\n".encode() + chunk + b"\r\n")
                until(lambda: len(stages()) == STREAMS, "concurrent aborts never occupied eight slots")
                staged.wait()

        staged = Barrier(STREAMS, timeout=15)
        simultaneous(abort_upload)
        until(lambda: not stages(), "disconnected uploads left staging files")
        assert not list(shared.glob("aborted-*"))
        (shared / "hard-link").hardlink_to(shared / names[0])
        (shared / "sym-link").symlink_to(names[1])
        for name in ("hard-link", names[0], "sym-link"):
            status, _, _ = case.request("GET", route(name, download="1"), session=owner)
            assert status == 404, name
            case.call("DELETE", route(name), 404, session=owner)
        with (shared / "quota").open("wb") as quota:
            quota.truncate(MAX_BYTES)
        status, reply, _ = case.request("HEAD", route("quota", download="1"), session=owner)
        assert status == 200 and int(reply["Content-Length"]) == MAX_BYTES
        with (shared / "quota").open("ab") as quota:
            quota.truncate(MAX_BYTES + 1)
        status, _, _ = case.request("HEAD", route("quota", download="1"), session=owner)
        assert status == 413
        case.call("PUT", route("too-large"), 413, session=owner, headers={"Content-Length": str(MAX_BYTES + 1)})
        assert not stages() and not (shared / "too-large").exists()

        peak = rss_kib(case.proc.pid, "VmHWM")
        assert peak <= before + 64 * 1024, (before, peak)
        mib = STREAMS * SIZE / 1024**2
        return {"streams": STREAMS, "mib_per_file": SIZE / 1024**2, "bytes_per_direction": STREAMS * SIZE,
                "upload_s": round(put_time, 3), "upload_mib_s": round(mib / put_time, 2),
                "download_s": round(get_time, 3), "download_mib_s": round(mib / get_time, 2),
                "archive_restore_s": round(restore_time, 3), "verified_restored": STREAMS,
                "rss_before_kib": before, "peak_rss_kib": peak, "aborted_streams": STREAMS, "staging_residue": 0,
                "link_rejections": 6, "quota_boundary_bytes": MAX_BYTES}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bridge", type=lambda item: Path(item).resolve(strict=True), required=True)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="vessel-files-load-", dir=None) as directory:
        case = Case(args.bridge, Path(directory))
        shared = case.root / "shared" / PROJECT
        shared.mkdir(parents=True)
        subprocess.run([case.binary, "members", "--state", str(case.state), "add-owner", "owner", "Fixture"],
                       input=PW + "\n", env=GIT_ENV, capture_output=True, text=True, check=True, timeout=15)
        try:
            case.start()
            owner = case.login("owner")
            case.call("POST", "/api/members/project", session=owner, body={"name": PROJECT})
            print(json.dumps(measure(case, owner, shared)), flush=True)
        finally:
            case.stop()


if __name__ == "__main__":
    main()
