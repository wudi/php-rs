#!/usr/bin/env python3
"""Alternate optimized CLIs and compare scalar loop checksums and median timings."""

import argparse
import os
from pathlib import Path
import statistics
import subprocess

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = Path(__file__).with_suffix(".php")
REGIONS = ("square", "branch", "nested", "arithmetic")


def run(binary):
    proc = subprocess.run(
        [binary, "-n", SCRIPT], check=True, stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT, text=True, timeout=30,
    )
    rows = proc.stdout.splitlines()
    if len(rows) != len(REGIONS):
        raise RuntimeError(f"{binary} produced unexpected output: {proc.stdout}")
    checks, times = [], []
    for row in rows:
        check, elapsed = map(int, row.split())
        checks.append(check)
        times.append(elapsed / 1_000_000)
    return checks, times


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("-r", type=int, default=9, help="number of measured runs per binary")
    parser.add_argument("--baseline", type=Path, help="saved php-rs executable")
    args = parser.parse_args()
    if args.r < 1:
        parser.error("at least one measured run is required")
    binaries = {
        "php": os.getenv("REF_PHP", ROOT / "target/php-reference-8.5.14-dev/sapi/cli/php"),
        "php-rs": os.getenv("PHP_RS", ROOT / "target/release/php-rs"),
    }
    if args.baseline:
        binaries["baseline"] = args.baseline.resolve()
    samples = {name: [] for name in binaries}
    expected = None
    for iteration in range(args.r + 1):
        for name in reversed(binaries) if iteration % 2 else binaries:
            checks, times = run(binaries[name])
            if expected is None:
                expected = checks
            if checks != expected:
                raise RuntimeError(f"{name} checksums {checks} differ from PHP {expected}")
            if iteration:
                samples[name].append(times)
    print(f"{'region':14}{'checksum':>14}", *(f"{name + ' ms':>14}" for name in binaries))
    for index, region in enumerate(REGIONS):
        medians = [statistics.median(row[index] for row in runs) for runs in samples.values()]
        print(f"{region:14}{expected[index]:14}", *(f"{ms:14.3f}" for ms in medians))


if __name__ == "__main__":
    main()
