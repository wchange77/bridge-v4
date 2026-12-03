#!/usr/bin/env python3
"""Run one pinned chaos workload and collect the listener high-water mark across restarts."""

import argparse
from contextlib import redirect_stdout
from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path
import sys
import time


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("driver", "bridge", "transcript"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--run", type=int, required=True)
    parser.add_argument("--seed", type=int, default=20261202)
    parser.add_argument("--version", choices=("baseline", "candidate"), required=True)
    args = parser.parse_args()

    sys.path.insert(0, str(args.driver.parent))
    spec = spec_from_file_location("common_chaos_driver", args.driver)
    module = module_from_spec(spec)
    spec.loader.exec_module(module)
    peaks = {}

    class MonitoredCase(module.Case):
        def record(self):
            if self.proc is not None and self.proc.poll() is None:
                peaks[self.proc.pid] = module.rss_kib(self.proc.pid, "VmHWM")

        def start(self):
            super().start()
            original_kill = self.proc.kill

            def tracked_kill():
                self.record()
                original_kill()

            self.proc.kill = tracked_kill

        def stop(self):
            self.record()
            super().stop()

    module.Case = MonitoredCase
    sys.argv = [str(args.driver), "--bridge", str(args.bridge), "--seed", str(args.seed)]
    started = time.monotonic()
    with args.transcript.open("w", encoding="utf-8") as log, redirect_stdout(log):
        module.main()
    assert peaks
    print(json.dumps({
        "run": args.run,
        "version": args.version,
        "seed": args.seed,
        "elapsed_s": round(time.monotonic() - started, 3),
        "peak_rss_kib": max(peaks.values()),
        "listener_high_water_kib": list(peaks.values()),
    }))


if __name__ == "__main__":
    main()
