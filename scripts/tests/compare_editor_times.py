"""Alternate two operation_profile builds on one machine. See docs/performance.md."""

import argparse
import json
from math import ceil, isfinite
from statistics import median
import subprocess
from pathlib import Path

from benchmark_editor_allocations import LIMITS, ROOT

REPEATS = dict(parse=16, open=8, write=16, preview=16, pick=256,
               move=128, level=16, glb=1024)


def sample(binary, case):
    n = REPEATS[case]
    result = json.loads(subprocess.check_output([binary, case, str(n)], cwd=ROOT))
    samples = result["samples_ns"]
    if (result["case"] != case or result["result"] != LIMITS[case][0]
            or len(samples) != n or any(v <= 0 for v in samples)):
        raise ValueError(f"{case}: invalid workload result")
    return samples


def summary(samples):
    ordered = sorted(samples)
    return {f"p{p}_ns": ordered[ceil(len(ordered) * p / 100) - 1]
            for p in (50, 95, 99)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("--case", action="append", choices=REPEATS)
    parser.add_argument("--pairs", type=int, default=8)
    parser.add_argument("--max-slowdown-percent", type=float, default=10)
    args = parser.parse_args()
    limit = args.max_slowdown_percent
    if args.pairs < 2 or not isfinite(limit) or limit < 0:
        parser.error("use at least two pairs and a nonnegative finite limit")
    versions = (args.baseline.resolve(strict=True), args.candidate.resolve(strict=True))
    failed = False
    for case in args.case or REPEATS:
        times = ([], [])
        ratios = []
        for i in range(args.pairs):
            pair = {}
            for v in ((0, 1) if i % 2 == 0 else (1, 0)):
                pair[v] = sample(versions[v], case)
                times[v].extend(pair[v])
            ratios.append(median(pair[1]) / median(pair[0]))
        change = (median(ratios) - 1) * 100
        print(json.dumps(dict(case=case, baseline=summary(times[0]),
                              candidate=summary(times[1]), paired_change_pct=change,
                              over_budget=change > limit)), flush=True)
        failed |= change > limit
    return int(failed)


if __name__ == "__main__":
    raise SystemExit(main())
