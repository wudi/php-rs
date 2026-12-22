#!/usr/bin/env python3
"""Measure cold-branch frame allocation with and without exception regions."""
import argparse
import json
import os
from pathlib import Path
import re
import statistics
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
REFERENCE = ROOT / "target/php-reference-8.5.14-dev/sapi/cli/php"
CALLS = 50_000


def programs(n):
    block = "$v=$v+1;" * n
    yield "plain", block
    yield "try", "try{" + block + "}catch(Throwable){}"
    yield "separate", "try{$v++;}catch(Throwable){}" + block


def measure(script, binaries, reps):
    results = {key: {"samples_ns": []} for key in binaries}
    for key, binary in binaries.items():
        if key != "php":
            dump = subprocess.check_output([binary, "-n", "--opcodes", script],
                                           stderr=subprocess.STDOUT, text=True)
            header = re.search(r"^f .* slots=(\d+)", dump, re.M)
            if header is None:
                raise ValueError(f"No slot count for f in {binary}")
            results[key]["slots"] = int(header[1])
    for trial in range(reps + 1):
        for key in reversed(binaries) if trial % 2 else binaries:
            output = subprocess.check_output([binaries[key], "-n", script],
                                             stderr=subprocess.STDOUT, text=True)
            checksum, elapsed = output.split()
            if checksum != str(7 * CALLS):
                raise ValueError(f"Incorrect checksum from {key}: {checksum}")
            if trial:
                results[key]["samples_ns"].append(int(elapsed) / CALLS)
    for row in results.values():
        row["median_ns"] = statistics.median(row["samples_ns"])
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", required=True, type=Path)
    parser.add_argument("--candidate", type=Path, default=ROOT / "target/release/php-rs")
    parser.add_argument("--reference", type=Path, default=os.getenv("REF_PHP", REFERENCE))
    parser.add_argument("--reps", type=int, default=7)
    args = parser.parse_args()
    if args.reps < 1:
        parser.error("reps must be positive")
    binaries = {"baseline": args.baseline, "candidate": args.candidate, "php": args.reference}
    with tempfile.TemporaryDirectory() as folder:
        script = Path(folder) / "cold.php"
        for n in (8, 128, 510, 511, 1024, 2048):
            for mode, block in programs(n):
                script.write_text(
                    "<?php function f($v,$cold){if($cold){" + block + "}return $v;} "
                    "$sum=0;$start=hrtime(true);for($i=0;$i<" + str(CALLS) +
                    ';++$i)$sum+=f(7,false);echo $sum," ",hrtime(true)-$start,"\\n";'
                )
                print(json.dumps({"assignments": n, "mode": mode,
                                  "results": measure(script, binaries, args.reps)}), flush=True)


if __name__ == "__main__":
    main()
