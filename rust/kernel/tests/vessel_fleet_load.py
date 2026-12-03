#!/usr/bin/env python3
"""Measure Fleet and Pod HTTP reads while an isolated bridge persists device reports."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from http.client import HTTPConnection
import json
from math import ceil
from pathlib import Path
import subprocess
import tempfile
from threading import Barrier, Event
import time

from vessel_migration import Case, GIT_ENV, POD, PW

DEVICES = 100
FLEET = "/api/fleet"
REPORT = "/api/vessel/fleet/report"
SECRET_MARKERS = ("/home/fixture-user/mount", "10.44.12.91", "fixture-local-host", "fixture-local-user")


def report(i, timestamp=None):
    payload = {"status": "online", "ip": SECRET_MARKERS[1], "hostname": SECRET_MARKERS[2], "path": SECRET_MARKERS[0],
               "disks": [{"id": "data", "used_pct": -52.9 if i % 2 else 73.0, "used": 529, "total": 1000,
                          "mount": SECRET_MARKERS[0]}]}
    if timestamp is not None:
        payload.update(sampled_at=timestamp, username=SECRET_MARKERS[3])
    return payload


def push(case, token, row, expected=200):
    return case.call("POST", REPORT, expected, bearer=token, body=row, timeout=60)[1]


def assert_view(payload, negative):
    assert payload["ok"], payload
    devices = payload["devices"]
    assert len(devices) == DEVICES and len({row["name"] for row in devices}) == DEVICES
    disks = [row["disks"][0] for row in devices]
    assert sum(disk["status"] == "unknown" and disk["used_pct"] is None for disk in disks) == negative
    return devices


def check_order(case, owner, token):
    sampled_at = int(time.time())
    newest = push(case, token, report(0, sampled_at))
    case.check(not newest.get("ignored"), "valid clock skew should persist")
    for earlier in (sampled_at - 37, sampled_at):
        reply = push(case, token, report(1, earlier))
        case.check(reply["ignored"] and reply["collected_at"] == newest["collected_at"], "out-of-order or duplicate sample changed state")
    for too_far in (sampled_at - 3600, sampled_at + 3600, -2**63, 2**63 - 1):
        push(case, token, report(1, too_far), expected=400)
    updated = push(case, token, report(1, sampled_at + 17))
    assert not updated.get("ignored")
    assert_view(case.call("GET", FLEET, session=owner)[1], 51)
    # Restore the original reading with newer observation time for the measured workload.
    push(case, token, report(0, sampled_at + 18))


def quantiles(samples):
    ordered = sorted(samples)
    return {"n": len(ordered), **{f"p{p}_ms": round(ordered[ceil(p * len(ordered) / 100) - 1] / 1e6, 3)
                                 for p in (50, 95, 99)}}


def benchmark(case, owner, tokens):
    readers, writers, pairs = 4, 4, 160
    start = Barrier(readers + writers, timeout=15)
    finished = Event()

    def fetch():
        timings = {FLEET: [], POD: []}
        with closing(HTTPConnection("127.0.0.1", case.port, timeout=20)) as conn:
            conn.connect()
            start.wait()
            for _ in range(pairs):
                for path, samples in timings.items():
                    before = time.perf_counter_ns()
                    conn.request("GET", path, headers={"Cookie": owner})
                    response = conn.getresponse()
                    body = response.read()
                    samples.append(time.perf_counter_ns() - before)
                    assert response.status == 200, (path, response.status, body)
                    payload = json.loads(body)
                    if path == FLEET:
                        assert_view(payload, 50)
                        assert all(marker.encode() not in body for marker in SECRET_MARKERS)
                    else:
                        assert any(row["project_id"] == "fleet-fixture" for row in payload["projects"])
        return timings

    def write(worker):
        start.wait()
        count = 0
        while not finished.is_set():
            i = (worker + count * writers) % DEVICES
            row = report(i)
            if i % 2 == 0:
                row["disks"][0]["used_pct"] = 72.0 if count % 2 else 73.0
            assert push(case, tokens[i], row)["durability"] == "confirmed"
            count += 1
        return count

    with ThreadPoolExecutor(max_workers=readers + writers) as pool:
        writes = [pool.submit(write, writer) for writer in range(writers)]
        gets = [pool.submit(fetch) for _ in range(readers)]
        try:
            load = [job.result() for job in gets]
        finally:
            finished.set()
        writes = sum(job.result() for job in writes)
    assert writes >= readers, f"only {writes} updates competed with GETs"
    return {"get_fleet": quantiles([i for row in load for i in row[FLEET]]),
            "get_pod": quantiles([i for row in load for i in row[POD]]),
            "concurrent_reports": writes}


def run(binary, order_checks):
    with tempfile.TemporaryDirectory(prefix="vessel-fleet-load-", dir=None) as directory:
        case = Case(binary, Path(directory))
        subprocess.run([case.binary, "members", "--state", str(case.state), "add-owner", "owner", "Fixture"],
                       input=PW + "\n", env=GIT_ENV, capture_output=True, text=True, check=True, timeout=15)
        try:
            case.start()
            owner = case.login("owner")

            def admin(path, body):
                return case.call("POST", "/api/members/" + path, session=owner, body=body)[1]

            admin("project", {"name": "fleet-fixture"})
            tokens = [admin("link-token", {"member": "owner", "device": f"fixture-{i:03}"})["token"] for i in range(DEVICES)]
            gate = Barrier(DEVICES, timeout=15)

            def first(i):
                gate.wait()
                return push(case, tokens[i], report(i))

            start = time.perf_counter_ns()
            with ThreadPoolExecutor(max_workers=DEVICES) as pool:
                assert all(row["durability"] == "confirmed" for row in pool.map(first, range(DEVICES)))
            burst_ms = (time.perf_counter_ns() - start) / 1e6
            if order_checks:
                check_order(case, owner, tokens[0])
            result = benchmark(case, owner, tokens)
            status, _, body = case.request("GET", FLEET, session=owner)
            assert status == 200 and all(marker.encode() not in body for marker in SECRET_MARKERS)
            assert all(marker not in (case.state / "fleet.json").read_text() for marker in SECRET_MARKERS)
            return {"devices": DEVICES, "simultaneous_report_ms": round(burst_ms, 3),
                    "negative_disks": 50, "transport_metadata_leaks": 0, "errors": 0,
                    "timestamp_order_checks": order_checks, **result}
        finally:
            case.stop()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    path = lambda file: Path(file).resolve(strict=True)
    parser.add_argument("--bridge", type=path, required=True)
    parser.add_argument("--against", type=path)
    parser.add_argument("--runs", type=int, default=1)
    args = parser.parse_args()
    versions = [("candidate", args.bridge)]
    if args.against:
        versions.insert(0, ("baseline", args.against))
    for index in range(args.runs):
        for label, binary in versions if index % 2 == 0 else reversed(versions):
            # Order/skew cases only run in an unpaired regression test. Metrics use the identical wire workload on both builds.
            data = run(binary, not args.against)
            print(json.dumps({"run": index + 1, "version": label, **data}), flush=True)
            if not args.against:
                assert data["get_fleet"]["p99_ms"] < 5, data


if __name__ == "__main__":
    main()
