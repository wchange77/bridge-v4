#!/usr/bin/env python3
"""Record and check the external edge of a disposable fixed-egress lab."""

import argparse
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import re
import signal
import struct
import subprocess
import tempfile
import time


CASES = ("proxy-cut", "same-asn-ip", "asn-drift")
PLANES = ("guest", "fixed", "alternate")
MAX_PACKETS = 200_000
MAX_SECONDS = 180


def require(condition, message):
    if not condition:
        raise ValueError(message)


def file_hash(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def capture(case, plane, interface, directory, seconds):
    require(20 <= seconds <= MAX_SECONDS, "Capture duration must be 20–180 seconds")
    directory.mkdir(parents=True, exist_ok=True)
    stem = directory / f"{case}.{plane}"
    pcap = Path(f"{stem}.pcap")
    stamp = Path(f"{stem}.capture.json")
    require(not stamp.exists(), "Use a fresh evidence directory")
    with pcap.open("xb") as data:
        with tempfile.TemporaryFile() as log:
            args = ["tcpdump", "-i", interface, "-Q", "in", "-y", "EN10MB",
                    "-n", "-s", "64", "-U", "-c", str(MAX_PACKETS), "-w", "-"]
            started = time.monotonic()
            start_ms = time.time_ns() // 1_000_000
            with subprocess.Popen(args, stdout=data, stderr=log) as process:
                try:
                    process.wait(timeout=seconds)
                except subprocess.TimeoutExpired:
                    process.send_signal(signal.SIGINT)
                    process.wait(timeout=5)
                require(process.returncode == 0, "tcpdump failed")
            elapsed = time.monotonic() - started
            log.seek(0)
            stats = log.read().decode("utf-8", errors="replace")
    packets = re.search(r"^(\d+) packets? captured$", stats, re.MULTILINE)
    drops = re.search(r"^(\d+) packets? dropped by kernel$", stats, re.MULTILINE)
    require(elapsed >= seconds and packets and int(packets[1]) < MAX_PACKETS
            and drops and drops[1] == "0", "Capture stopped early, saturated, or dropped packets")
    evidence = {"seconds": seconds, "packets": int(packets[1]), "kernel_drops": 0,
                "start_ms": start_ms, "end_ms": time.time_ns() // 1_000_000,
                "sha256": file_hash(pcap)}
    with stamp.open("x", encoding="utf-8") as output:
        json.dump(evidence, output)
    return evidence


def packet_count(path, expression):
    command = ["tcpdump", "-nqt", "-r", str(path), expression]
    result = subprocess.run(command, capture_output=True, timeout=20, check=True)
    require(len(result.stderr.splitlines()) == 1, "Packet capture could not be read cleanly")
    return len(result.stdout.splitlines())


def wire_counts(path, allowed):
    outside = f"(ip or ip6) and not {allowed}" if allowed else "ip or ip6"
    return {
        "allowed_packets": packet_count(path, allowed) if allowed else 0,
        "outside_packets": packet_count(path, outside)
        + packet_count(path, "ether proto 0x8100 or ether proto 0x88a8"),
    }


def sample(value):
    require(isinstance(value, dict) and set(value) == {"ip", "asn"}, "Invalid IP/ASN evidence")
    ip = ipaddress.ip_address(value["ip"])
    asn = value["asn"]
    require(ip.is_global and not ip.is_multicast and type(asn) is int and 0 < asn <= 0xFFFFFFFF,
            "Invalid public IP/ASN")
    return ip, asn


def verify_observation(case, evidence):
    baseline = sample(evidence["baseline"])
    seen = evidence["observed"]
    if case == "proxy-cut":
        require(seen is None, "Proxy-cut must have no observation")
    else:
        observed = sample(seen)
        if case == "same-asn-ip":
            require(observed[0] != baseline[0] and observed[1] == baseline[1], "Wrong IP-only fault")
        else:
            require(observed[1] != baseline[1], "ASN must differ")
    require(evidence["before_run"] is True and evidence["after_run"] is False
            and evidence["child_stopped"] is True, "No successful baseline and confirmed stop")
    before, after = evidence["denied_before"], evidence["denied_after"]
    require(type(before) is int and type(after) is int and 0 <= before <= after - 4,
            "Four off-proxy IPv4, IPv6, and DNS controls must hit the deny counter")
    return baseline


def verify(directory, proxy, port):
    require(1 <= port <= 65535, "Invalid proxy port")
    result = {}
    fixed = None
    proxy = ipaddress.ip_address(proxy)
    family = "ip" if proxy.version == 4 else "ip6"
    guest_allow = f"({family} and dst host {proxy} and tcp dst port {port})"
    for case in CASES:
        evidence = json.loads((directory / (case + ".json")).read_text(encoding="utf-8"))
        baseline = verify_observation(case, evidence)
        require(fixed is None or baseline == fixed, "Cases used different fixed baselines")
        fixed = baseline
        canary = ipaddress.ip_address(evidence["canary"])
        family = "ip" if baseline[0].version == 4 else "ip6"
        fixed_allow = f"({family} and src host {baseline[0]} and dst host {canary} and tcp dst port 443)"
        result[case] = {}
        for plane, allowed in zip(PLANES, [guest_allow, fixed_allow, None]):
            name = f"{case}.{plane}"
            pcap = directory / (name + ".pcap")
            stamp = json.loads((directory / (name + ".capture.json")).read_text(encoding="utf-8"))
            require(20 <= stamp["seconds"] <= MAX_SECONDS and 0 <= stamp["packets"] < MAX_PACKETS
                    and stamp["kernel_drops"] == 0 and stamp["sha256"] == file_hash(pcap),
                    "Incomplete capture or changed evidence for " + name)
            require(stamp["start_ms"] < evidence["fault_ms"] <= evidence["stopped_ms"] < stamp["end_ms"],
                    "Capture did not cover fault and stop for " + name)
            counts = wire_counts(pcap, allowed)
            require(plane == "alternate" or counts["allowed_packets"] > 0,
                    "Missing positive packet control for " + name)
            require(counts["outside_packets"] == 0, f"{name}: {counts['outside_packets']} outside packets")
            result[case][plane] = {**counts, "kernel_drops": stamp["kernel_drops"]}
    return result


def self_test():
    def frame(destination, port, tcp=True, source="198.51.100.2"):
        target = ipaddress.ip_address(destination)
        transport = 6 if tcp else 17
        if target.version == 4:
            header = struct.pack("!BBHHHBBH4s4s", 0x45, 0, 40, 0, 0, 64, transport, 0,
                                 ipaddress.ip_address(source).packed, target.packed)
        else:
            header = struct.pack("!IHBB16s16s", 6 << 28, 20, transport, 64,
                                 ipaddress.ip_address("2001:db8::1").packed, target.packed)
        payload = struct.pack("!HH", 32100, port) + bytes(16)
        return bytes(12) + struct.pack("!H", 0x800 if target.version == 4 else 0x86DD) + header + payload

    def write_pcap(path, frames):
        with path.open("wb") as out:
            out.write(struct.pack("<IHHIIII", 0xA1B2C3D4, 2, 4, 0, 0, 96, 1))
            for frame_bytes in frames:
                out.write(struct.pack("<IIII", 1, 0, len(frame_bytes), len(frame_bytes)))
                out.write(frame_bytes)

    proxy = "192.0.2.2"
    canary = "192.0.2.3"
    with tempfile.TemporaryDirectory() as scratch:
        directory = Path(scratch)
        def fixture(case, plane, frames):
            path = directory / f"{case}.{plane}.pcap"
            write_pcap(path, frames)
            (directory / f"{case}.{plane}.capture.json").write_text(json.dumps({
                "seconds": 60, "packets": len(frames), "kernel_drops": 0, "sha256": file_hash(path),
                "start_ms": 0, "end_ms": 60_000,
            }), encoding="utf-8")
        for case, observed in zip(CASES, [None, {"ip": "8.8.4.4", "asn": 15169},
                                          {"ip": "8.8.8.8", "asn": 13335}]):
            fixture(case, "guest", [frame(proxy, 3128)])
            fixture(case, "fixed", [frame(canary, 443, source="8.8.8.8")])
            fixture(case, "alternate", [])
            (directory / (case + ".json")).write_text(json.dumps({
                "baseline": {"ip": "8.8.8.8", "asn": 15169}, "observed": observed,
                "before_run": True, "after_run": False, "child_stopped": True,
                "denied_before": 0, "denied_after": 4, "canary": canary,
                "fault_ms": 20_000, "stopped_ms": 30_000,
            }), encoding="utf-8")
        assert len(verify(directory, proxy, 3128)) == len(CASES)
        outside = [frame(proxy, 3128), frame(canary, 3128),
                   frame(proxy, 53, False), frame("2001:db8::2", 443)]
        write_pcap(directory / f"{CASES[-1]}.guest.pcap", outside)
        try:
            verify(directory, proxy, 3128)
        except ValueError as issue:
            assert "changed evidence" in str(issue)
        else:
            raise AssertionError("Changed evidence passed")
        fixture(CASES[-1], "guest", outside)
        try:
            verify(directory, proxy, 3128)
        except ValueError as issue:
            assert "3 outside packets" in str(issue)
        else:
            raise AssertionError("Off-proxy traffic passed")
        fixture(CASES[-1], "guest", [frame(proxy, 3128)])
        fixture(CASES[-1], "fixed", [frame(canary, 443, source="8.8.8.8"),
                                    frame(canary, 443, source="8.8.4.4")])
        try:
            verify(directory, proxy, 3128)
        except ValueError as issue:
            assert "asn-drift.fixed: 1 outside packets" in str(issue)
        else:
            raise AssertionError("Traffic from a different public IP passed")
        fixture(CASES[-1], "fixed", [frame(canary, 443, source="8.8.8.8")])
        fixture(CASES[-1], "alternate", [frame(canary, 443, source="8.8.8.8")])
        try:
            verify(directory, proxy, 3128)
        except ValueError as issue:
            assert "asn-drift.alternate: 1 outside packets" in str(issue)
        else:
            raise AssertionError("Traffic through a different ASN passed")
    return {"self_test": "passed", "cases": len(CASES), "planes_per_case": len(PLANES)}


def main():
    os.umask(0o077)
    os.environ["LC_ALL"] = "C"
    parser = argparse.ArgumentParser(description=__doc__)
    subcommands = parser.add_subparsers(dest="action", required=True)
    record = subcommands.add_parser("capture")
    record.add_argument("case", choices=CASES)
    record.add_argument("plane", choices=PLANES)
    record.add_argument("interface")
    record.add_argument("directory", type=Path)
    record.add_argument("--seconds", type=int, default=90)
    check = subcommands.add_parser("verify")
    check.add_argument("directory", type=Path)
    check.add_argument("proxy_address")
    check.add_argument("proxy_port", type=int)
    subcommands.add_parser("self-test")
    args = parser.parse_args()
    try:
        if args.action == "capture":
            result = capture(args.case, args.plane, args.interface, args.directory, args.seconds)
        elif args.action == "verify":
            result = verify(args.directory, args.proxy_address, args.proxy_port)
        else:
            result = self_test()
        print(json.dumps(result, sort_keys=True))
    except (ValueError, OSError, KeyError, subprocess.SubprocessError) as issue:
        parser.exit(1, f"FAIL: {issue}\n")


if __name__ == "__main__":
    main()
