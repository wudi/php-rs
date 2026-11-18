#!/usr/bin/env python3
"""Profile JIT compilation and VM-boundary execution for a PHP CLI script."""

import argparse
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys
import time

PREFIX = b"PHPRS_JIT_STATS "


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=Path(__file__).resolve().parents[2] / "target/release/php-rs")
    parser.add_argument("-r", "--repeats", type=int, default=7)
    parser.add_argument("script", type=Path)
    parser.add_argument("args", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    if args.repeats < 1:
        parser.error("--repeats must be positive")

    command = [str(args.binary.resolve()), "-n", "--run", str(args.script.resolve()), *args.args]
    env = {**os.environ, "PHPRS_JIT": "1", "PHPRS_JIT_STATS": "1"}
    samples = []
    for _ in range(args.repeats):
        start = time.perf_counter_ns()
        process = subprocess.run(command, capture_output=True, env=env, timeout=60)
        elapsed_ms = (time.perf_counter_ns() - start) / 1e6
        reports = []
        for line in process.stderr.splitlines(keepends=True):
            if line.startswith(PREFIX):
                reports.append(json.loads(line[len(PREFIX):]))
            else:
                sys.stderr.buffer.write(line)
        process.check_returncode()
        if not reports:
            raise RuntimeError("interpreter emitted no JIT statistics")
        samples.append({"process_ms": elapsed_ms, "vms": reports})

    json.dump({
        "command": command,
        "median_process_ms": statistics.median(sample["process_ms"] for sample in samples),
        "samples": samples,
    }, sys.stdout, indent=2)
    print()


if __name__ == "__main__":
    main()
