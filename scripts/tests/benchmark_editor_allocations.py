"""Check warmed editor allocations on Linux with Heaptrack. See docs/performance.md."""

import argparse
import gzip
import json
import os
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
# Result signature, allocation calls, cumulative bytes requested. Keep headroom
# for compiler/library changes. Recheck the workload before updating a limit.
LIMITS = {
    "parse": (2860, 6000, 6700000),
    "open": (2860, 187000, 57200000),
    "write": (2556437, 1160, 4000000),
    "preview": (46916, 6460, 31400000),
    "pick": (240, 17, 6700),
    "move": (2496, 1300, 1320000),
    "level": (221580, 29500, 8700000),
    "glb": (158916, 36, 550000),
}


def totals(lines):
    """Interpret Heaptrack 1.5 allocation definitions and allocation events."""
    sizes = []
    calls = requested = phase = 0
    for line in lines:
        if line.startswith(b"a "):
            sizes.append(int(line.split()[1], 16))
        elif line.startswith(b"+ "):
            index = int(line.split()[1], 16)
            if not 0 <= index < len(sizes):
                raise ValueError("invalid allocation index")
            size = sizes[index]
            if size in (390017, 390019):
                if phase != (0 if size == 390017 else 1):
                    raise ValueError("duplicate or misordered workload marker")
                phase += 1
            elif phase == 1:
                calls += 1
                requested += size
    if phase != 2:
        raise ValueError("missing workload marker")
    return calls, requested


def read_trace(path):
    if path.suffix == ".gz":
        with gzip.open(path) as trace:
            return totals(trace)
    with subprocess.Popen(["zstd", "-dc", path], stdout=subprocess.PIPE) as proc:
        with proc.stdout as trace:
            result = totals(trace)
        if proc.wait():
            raise ValueError("could not decompress Heaptrack output")
        return result


def measure(binary, case):
    with tempfile.TemporaryDirectory() as folder:
        prefix = Path(folder) / "trace"
        run = subprocess.run(
            ["heaptrack", "--record-only", "-o", prefix, binary, case, "1"],
            cwd=ROOT, env=dict(os.environ, HERON_PROFILE_ALLOCATIONS="1"),
            text=True, stdout=subprocess.PIPE, check=True,
        )
        # Heaptrack may exit successfully even if the child did not.
        data, = [json.loads(s) for s in run.stdout.splitlines() if s.startswith("{")]
        if (data["case"] != case or data["result"] != LIMITS[case][0]
                or len(data["samples_ns"]) != 1):
            raise ValueError(f"{case}: unexpected workload result {data}")
        trace, = [p for p in prefix.parent.iterdir() if p.suffix in (".gz", ".zst")]
        return read_trace(trace)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path,
                        default=ROOT / "target/release/examples/operation_profile")
    parser.add_argument("--case", action="append", choices=LIMITS)
    parser.add_argument("--report-only", action="store_true")
    args = parser.parse_args()
    failed = False
    for case in args.case or LIMITS:
        calls, requested = measure(args.binary.resolve(strict=True), case)
        _, call_limit, byte_limit = LIMITS[case]
        over = calls > call_limit or requested > byte_limit
        print(json.dumps(dict(case=case, calls=calls, requested_bytes=requested,
                              over_budget=over)), flush=True)
        failed |= over
    return int(failed and not args.report_only)


if __name__ == "__main__":
    raise SystemExit(main())
