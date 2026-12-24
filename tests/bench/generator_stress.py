#!/usr/bin/env python3
"""Rotate release CLIs on generator depth controls, saving every observation."""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile
import time

HERE = Path(__file__).resolve().parent
TARGET = HERE.parents[1] / "target"
DEPTHS = (0, 1, 8, 64)


def workloads():
    yield "startup", None, ["-r", "echo 1;"]
    for depth in (*DEPTHS, 512):
        # Keep the very deep control short to measure memory at suspension.
        count = "64" if depth == 512 else "8192"
        for placement, expression in (("before", "none"), ("after", "none"),
                                      ("before", "mul-first"), ("before", "mul-second"),
                                      ("before", "call-second")):
            name = placement if expression == "none" else expression
            yield name, depth, [HERE / "generator_placement.php", str(depth), count,
                                placement, expression]
        for variant in ("read", "swap"):
            yield variant, depth, [HERE / "generator_swapped_calls.php", str(depth), count, variant]


def measure(binary, arguments):
    with tempfile.TemporaryFile("w+") as stream:
        start = time.perf_counter_ns()
        with subprocess.Popen([binary, "-n", *arguments], stdout=stream, stderr=subprocess.STDOUT) as proc:
            _, status, usage = os.wait4(proc.pid, 0)
            proc.returncode = os.waitstatus_to_exitcode(status)
        elapsed = time.perf_counter_ns() - start
        stream.seek(0)
        output = stream.read().strip()
    if proc.returncode or len(output.splitlines()) != 1:
        raise RuntimeError(f"{binary} {arguments} status {proc.returncode}: {output!r}")
    if arguments[0] == "-r":
        payload, ns = output, elapsed
        if payload != "1":
            raise ValueError(f"unexpected startup output: {payload!r}")
    else:
        payload, timing = output.rsplit(" ", 1)
        ns = float(timing)
        if not math.isfinite(ns) or ns <= 0:
            raise ValueError(f"invalid time: {timing!r}")
    rss = usage.ru_maxrss * (1 if sys.platform == "darwin" else 1024)
    return {"payload": payload, "ns": ns, "wall_ns": elapsed, "rss_bytes": rss,
            "status": proc.returncode}


def summary(rows):
    values = sorted(row["ns"] for row in rows)
    return {
        "median_ns": statistics.median(values),
        "p95_ns": values[math.ceil(len(values) * .95) - 1],
        "p99_ns": values[math.ceil(len(values) * .99) - 1],
        "median_rss_bytes": statistics.median(row["rss_bytes"] for row in rows),
        "median_wall_ns": statistics.median(row["wall_ns"] for row in rows),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--candidate", type=Path, default=TARGET / "release/php-rs")
    parser.add_argument("--reference", type=Path,
                        default=os.getenv("REF_PHP", TARGET / "php-reference-8.5.14-dev/sapi/cli/php"))
    parser.add_argument("--raw", type=Path, required=True)
    parser.add_argument("--reps", type=int, default=21)
    parser.add_argument("--reverse", action="store_true")
    args = parser.parse_args()
    if args.reps < 1 or not hasattr(os, "wait4"):
        parser.error("positive --reps and os.wait4 support required")
    binaries = {"baseline": args.baseline, "candidate": args.candidate, "php": args.reference}
    hashes = {name: hashlib.sha256(path.read_bytes()).hexdigest() for name, path in binaries.items()}
    results = []
    order = list(reversed(binaries)) if args.reverse else list(binaries)
    for mode, depth, arguments in workloads():
        samples = {key: [] for key in binaries}
        payloads = set()
        for trial in range(args.reps + 1):
            offset = trial % len(order)
            for key in order[offset:] + order[:offset]:
                row = measure(binaries[key], arguments)
                payloads.add(row["payload"])
                if trial:
                    samples[key].append(row)
        if len(payloads) != 1:
            raise ValueError(f"{mode} depth {depth}: outputs disagree {payloads}")
        metrics = {key: summary(rows) for key, rows in samples.items()}
        results.append({"mode": mode, "depth": depth, "summary": metrics, "samples": samples})
        print(mode, depth, *(f"{k}={v['median_ns']:.2f}" for k, v in metrics.items()), flush=True)
    # Each point is a median. Exclude the short, deep memory control.
    slopes = {}
    for mode in sorted({row["mode"] for row in results if row["depth"] is not None}):
        points = {row["depth"]: row["summary"] for row in results if row["mode"] == mode}
        slopes[mode] = {
            key: statistics.linear_regression(
                DEPTHS, [points[d][key]["median_ns"] for d in DEPTHS]
            ).slope for key in binaries
        }
        print(mode, "ns/item/level", slopes[mode])
    args.raw.write_text(json.dumps({"sha256": hashes, "reps": args.reps, "order": order,
                                    "results": results, "slopes": slopes}, indent=2) + "\n")


if __name__ == "__main__":
    main()
