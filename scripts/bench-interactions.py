#!/usr/bin/env python3
"""Profile actual demo maps. Run before/after with identical flags, e.g.
python3 scripts/bench-interactions.py --gpu --runs 3 > timings.csv
Use --release for optimized builds. The tests never save to the input maps.
"""
import argparse
import csv
import json
import os
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
DEMOS = [ROOT / "demos" / name / (name + ".map") for name in ("relay_yard", "lantern_lane")]


def compile_tests(args):
    targets = {"editor_core": "bench_interactions"}
    flags = ["-p", "editor_core", "--lib"]
    if args.gpu:
        flags.extend(["-p", "render_wgpu", "--test", "headless"])
        targets["headless"] = "bench_viewport_interactions"
    if args.ui:
        flags.extend(["-p", "heron-brush"])
        targets["heron_brush"] = "perf_egui_material_browser"
    if args.release:
        flags.append("--release")
    cmd = ["cargo", "test", "--no-run", "--locked", "--message-format=json", *flags]
    result = subprocess.run(cmd, stdout=subprocess.PIPE, text=True, cwd=ROOT)
    found = {}
    for line in result.stdout.splitlines():
        obj = json.loads(line)
        if obj["reason"] == "compiler-message":
            print(obj["message"]["rendered"], file=sys.stderr)
        if obj["reason"] == "compiler-artifact" and obj["profile"]["test"] and obj.get("executable"):
            name = obj["target"]["name"]
            if name in targets:
                found[targets[name]] = obj["executable"]
    result.check_returncode()
    if found.keys() != set(targets.values()):
        raise RuntimeError("Missing test binary")
    return found


def samples(binary, test, path):
    env = dict(os.environ, HERON_PROFILE_MAP=str(path.resolve()))
    run = subprocess.run([binary, "--ignored", "--nocapture", "--test-threads=1", test],
                         cwd=ROOT, env=env, text=True, stdout=subprocess.PIPE,
                         stderr=subprocess.STDOUT)
    timings = re.findall(r"HERON (\w+) (\d+) (\d+)", run.stdout)
    if run.returncode or not timings:
        raise RuntimeError(run.stdout)
    for name, median, p95 in timings:
        yield name, "ns", median, p95
    for name, count in re.findall(r"COUNTER (\w+) (\d+)", run.stdout):
        yield name, "count", count, ""


def ui_samples(binary):
    env = dict(os.environ, HERON_BENCH_TEXTURES="1000", HERON_BENCH_SIZES="1000")
    run = subprocess.run([binary, "--ignored", "--nocapture", "--test-threads=1",
                          "perf_egui_material_browser", "perf_egui_flat_view_frames"],
                         cwd=ROOT, env=env, text=True, stdout=subprocess.PIPE,
                         stderr=subprocess.STDOUT)
    timings = re.findall(r"^  (.+?) +median +([\d.]+) ms +p95 +([\d.]+) ms", run.stdout, re.M)
    if run.returncode or not timings:
        raise RuntimeError(run.stdout)
    for name, median, p95 in timings:
        yield name, "ms", median, p95


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--gpu", action="store_true", help="also measure WGPU, requires a working adapter")
    parser.add_argument("--ui", action="store_true", help="also measure egui using generated brushes and textures")
    parser.add_argument("--cycles", type=int, default=0,
                        help="also open, edit and drop each map N times, sampling RSS on Unix")
    parser.add_argument("--release", action="store_true")
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("maps", nargs="*", type=Path, default=DEMOS)
    args = parser.parse_args()
    if args.runs < 1:
        parser.error("--runs must be positive")
    if args.cycles < 0:
        parser.error("--cycles cannot be negative")
    os.environ["HERON_BENCH_CYCLES"] = str(args.cycles)
    os.environ.setdefault("CARGO_BUILD_JOBS", "1")
    os.environ.setdefault("RAYON_NUM_THREADS", "1")
    os.environ.setdefault("CARGO_INCREMENTAL", "0")
    os.environ.setdefault("CARGO_PROFILE_TEST_DEBUG", "0")
    binaries = compile_tests(args)
    writer = csv.writer(sys.stdout)
    writer.writerow(["profile", "map", "run", "metric", "unit", "median_or_count", "p95"])
    profile = "release" if args.release else "test"
    if args.ui:
        ui = binaries.pop("perf_egui_material_browser")
        for i in range(1, args.runs + 1):
            for row in ui_samples(ui):
                writer.writerow([profile, "synthetic", i, *row])
            sys.stdout.flush()
    for path in args.maps:
        for i in range(1, args.runs + 1):
            for test, binary in binaries.items():
                for row in samples(binary, test, path):
                    writer.writerow([profile, path.name, i, *row])
                sys.stdout.flush()
        if args.cycles:
            for row in samples(binaries["bench_interactions"], "bench_document_lifetime", path):
                writer.writerow([profile, path.name, 1, *row])
            sys.stdout.flush()


if __name__ == "__main__":
    main()
