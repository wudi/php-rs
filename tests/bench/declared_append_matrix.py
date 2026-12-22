#!/usr/bin/env python3
"""Compare array appends and grouping with the flags and rotation from frameworks.py."""
import argparse
import json
import os
from pathlib import Path
import statistics
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import frameworks


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", required=True)
    parser.add_argument("--trials", required=True, type=Path)
    parser.add_argument("-r", type=int, default=9)
    args = parser.parse_args()
    if args.r < 1:
        parser.error("positive trial count required")
    os.environ["PHPRS_BENCH_WARM"] = "0"
    prefixes = frameworks.interpreter_commands(args.baseline)
    hashes = frameworks.fingerprints(prefixes)
    script = str(Path(__file__).resolve().with_suffix(".php"))
    trials = {}
    cases = [(case, size, 131072 // size) for size in (512, 8192)
             for case in ("traverse", "local", "nested", "declared", "implicit", "collection")]
    cases.append(("group", 144, 128))
    for case, size, rounds in cases:
        name = f"{case}-{size}"
        commands = {key: [*cmd, script, case, str(size), str(rounds)] for key, cmd in prefixes.items()}
        samples = {}
        times = frameworks.measure(commands, args.r, samples)
        divisor = rounds * (1 if case == "group" else size)
        unit = "ns/group" if case == "group" else "ns/item"
        medians = {key: ms * 1e6 / divisor for key, ms in times.items()}
        mad = {key: statistics.median(abs(row["ms"] - times[key]) for row in rows
                                      if not row["warmup"]) * 1e6 / divisor
               for key, rows in samples.items()}
        trials[name] = dict(commands=commands, runs=samples, unit=unit, median=medians, mad=mad)
        print(name, unit, *(f"{key}={value:.2f}±{mad[key]:.2f}" for key, value in medians.items()),
              f"change={times['php-rs'] / times['baseline'] - 1:+.2%}", flush=True)
    if frameworks.fingerprints(prefixes) != hashes:
        raise RuntimeError("executable changed during measurement")
    args.trials.write_text(json.dumps(dict(binaries_sha256=hashes, workloads=trials), indent=2) + "\n")


if __name__ == "__main__":
    main()
