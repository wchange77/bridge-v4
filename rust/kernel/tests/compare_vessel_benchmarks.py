#!/usr/bin/env python3
"""Compare paired Vessel release measurements and fail on median regressions above five percent."""

import argparse
from collections import defaultdict
import json
from math import isfinite
from pathlib import Path
from statistics import median


def versions(path, minimum_pairs):
    groups = defaultdict(dict)
    for line in path.read_text().splitlines():
        row = json.loads(line)
        if "run" not in row:  # KB index-build evidence is reported separately.
            continue
        runs = groups[row["version"]]
        assert row["run"] not in runs, (path, row["run"])
        runs[row["run"]] = row
    assert set(groups) == {"baseline", "candidate"}, path
    assert groups["baseline"].keys() == groups["candidate"].keys() and len(groups["baseline"]) >= minimum_pairs, path
    return groups


def samples(rows, version, keys):
    for row in rows[version].values():
        value = row
        for key in keys:
            value = value[key]
        assert isinstance(value, (int, float)) and isfinite(value) and value > 0, (version, keys, value)
        yield value


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for kind in ("http", "kb", "blake", "guard", "chaos"):
        parser.add_argument("--" + kind, type=Path, required=True)
    args = parser.parse_args()
    http = versions(args.http, 5)
    kb = versions(args.kb, 5)
    blake = versions(args.blake, 5)
    guard = versions(args.guard, 3)
    chaos = versions(args.chaos, 3)
    for row in guard["candidate"].values():
        assert row["committed"] == 640
        assert row["storage_errors"] == row["false_positives"] == row["wal_checkpoint_busy"] == 0
    assert all(row["errors"] == 0 and row["transport_metadata_leaks"] == 0 for row in http["candidate"].values())
    assert all(row["seed"] == chaos["baseline"][n]["seed"] for n, row in chaos["candidate"].items())
    for label, row in ((version, row) for version in kb for row in kb[version].values()):
        assert row["sections"] == 20_000
        assert all(row[mode]["http_errors"] == 0 for mode in ("fts5", "hybrid", "page-tree"))
        if label == "candidate":
            assert row["modified_documents"] == 1 and all(row[mode]["recall_at_5"] == 1.0 for mode in ("fts5", "hybrid", "page-tree"))
    metrics = [
        *[(f"{label} {percentile[:-3]}", "ms", data, (key, percentile), False)
          for label, data, key in [("GET Fleet", http, "get_fleet"), ("GET Pod", http, "get_pod"),
                                   ("FTS5", kb, "fts5"), ("Hybrid", kb, "hybrid"), ("PageIndex", kb, "page-tree")]
          for percentile in ("p50_ms", "p95_ms", "p99_ms")],
        ("BLAKE2b", "MiB/s", blake, ("mib_s",), True),
        ("Guard BEGIN IMMEDIATE", "writes/s", guard, ("writes_s",), True),
        ("Vessel chaos peak RSS", "KiB", chaos, ("peak_rss_kib",), False),
        ("Vessel chaos elapsed", "s", chaos, ("elapsed_s",), False),
    ]
    failed = []
    print("| Metric | Unit | Pairs | fac4191 | Candidate | Change |")
    print("| --- | --- | ---: | ---: | ---: | ---: |")
    for name, unit, data, keys, higher_is_better in metrics:
        baseline, candidate = (median(samples(data, version, keys)) for version in ("baseline", "candidate"))
        delta = 100 * (candidate - baseline) / baseline
        n = len(data["candidate"])
        print(f"| {name} | {unit} | {n} | {baseline:.3f} | {candidate:.3f} | {delta:+.2f}% |")
        if (delta < -5 if higher_is_better else delta > 5):
            failed.append(name)
    if median(samples(http, "candidate", ("get_fleet", "p99_ms"))) >= 5:
        failed.append("GET Fleet p99 limit")
    print(f"Regression gate: {'FAIL ' + ', '.join(failed) if failed else 'PASS'}")
    return int(bool(failed))


if __name__ == "__main__":
    raise SystemExit(main())
