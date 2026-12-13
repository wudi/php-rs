#!/usr/bin/env python3
"""Measure time per element across delegation depths with alternating CLIs."""

import argparse
import os
from pathlib import Path
import statistics
import subprocess

HERE = Path(__file__).resolve().parent
TARGET = HERE.parents[1] / "target"


def workloads():
    for mode in ("array", "yield"):
        for depth in (0, 3, 32, 128):
            yield f"{mode}/{depth}", [HERE / "generator_delegation.php", mode, str(depth)]
    for depth in (0, 32):
        yield f"pairs/{depth}", [HERE / "generator_pairs.php", str(depth)]
    for depth in (0, 6, 32):
        yield f"fragments/{depth}", [HERE / "generator_fragments.php", str(depth)]
    yield "ArrayIterator", [HERE / "iterator_fetch.php"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("-r", type=int, default=7, help="measured runs after warmup")
    parser.add_argument("--baseline", type=Path, help="saved php-rs executable")
    args = parser.parse_args()
    if args.r < 1:
        parser.error("at least one measured run is required")
    binaries = {"php": os.getenv("REF_PHP", TARGET / "php-reference-8.5.14-dev/sapi/cli/php")}
    if args.baseline:
        binaries["baseline"] = args.baseline.resolve()
    binaries["php-rs"] = os.getenv("PHP_RS", TARGET / "release/php-rs")
    print(f"{'mode/depth':15}", *(f"{name + ' ns':>14}" for name in binaries))
    for label, command in workloads():
        samples = {name: [] for name in binaries}
        for run in range(args.r + 1):
            for name in reversed(binaries) if run % 2 else binaries:
                # Each PHP workload checks its result before printing ns per element.
                output = subprocess.check_output(
                    [binaries[name], "-n", *command], stderr=subprocess.STDOUT, timeout=30,
                )
                elapsed = float(output)
                if run:
                    samples[name].append(elapsed)
        print(f"{label:15}", *(f"{statistics.median(v):14.2f}" for v in samples.values()),
              flush=True)


if __name__ == "__main__":
    main()
