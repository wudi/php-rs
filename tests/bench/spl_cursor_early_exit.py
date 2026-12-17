#!/usr/bin/env python3
"""Compare SPL cursor traversal and shared-array early exits."""

import argparse
import hashlib
import json
import os
import statistics
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = Path(__file__).with_suffix(".php")
PHP_RS = Path(os.environ.get("PHP_RS", ROOT / "target/release/php-rs"))
REF_PHP = Path(os.environ.get("REF_PHP", ROOT / "target/php-reference-8.5.14-dev/sapi/cli/php"))


def run(executable, suite, case, size, rounds):
    command = [str(executable), "-n", "-d", "opcache.enable=0", "-d", "opcache.enable_cli=0",
               "-d", "opcache.jit=disable", "-d", "opcache.jit_buffer_size=0",
               "-d", "pcre.jit=0", str(SCRIPT), suite, case, str(size), str(rounds)]
    result = subprocess.run(command, check=True, stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT, text=True, timeout=120)
    return json.loads(result.stdout)


def deletion_positions(size):
    """The five documented physical positions: ends, quarters and middle."""
    return (0, size // 4, size // 2, (3 * size) // 4, size - 1)


def cases(suite, size):
    result = []
    if suite in ("cursor", "all"):
        for kind in ("int", "string"):
            result.append(("cursor", f"{kind}-dense"))
            for hole in deletion_positions(size):
                result.append(("cursor", f"{kind}-sparse-{hole}"))
    if suite in ("roots", "all"):
        result.extend(("roots", name) for name in (
            "same-array", "direct-ref", "write-after-ref", "direct-write", "cold-build"
        ))
    if suite == "steady":
        result.extend([("steady", "break"), ("steady", "return")])
    if suite == "overwrite":
        result.extend((suite, name) for name in ("packed", "hole", "hash-int", "hash-string", "alias"))
    if suite in ("filter-sum", "starts-with", "has-filters"):
        result.append(("framework", suite))
    return result


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--suite", choices=(
        "cursor", "roots", "all", "steady", "overwrite", "filter-sum", "starts-with", "has-filters"),
        default="all")
    parser.add_argument("-r", "--reps", type=int, default=5)
    parser.add_argument("--rounds", type=int, help="explicit inner-loop rounds")
    parser.add_argument("--sizes", default="64,256,1024")
    parser.add_argument("--baseline", type=Path, help="older php-rs executable")
    parser.add_argument("--trials", type=Path, metavar="PATH", help="save every measured sample")
    args = parser.parse_args()
    if args.reps < 1 or (args.rounds is not None and args.rounds < 1):
        parser.error("--reps and --rounds must be positive")
    binaries = []
    if args.baseline:
        binaries.append(("baseline", args.baseline.resolve()))
    binaries.extend((("php-rs", PHP_RS.resolve()), ("reference", REF_PHP.resolve())))
    binary_sha = {name: hashlib.sha256(path.read_bytes()).hexdigest()
                  for name, path in binaries}
    trial_file = args.trials.open("w", encoding="utf-8") if args.trials else None
    try:
        for size_text in args.sizes.split(","):
            size = int(size_text)
            if size < 1:
                parser.error("sizes must be positive")
            if size < 2 and args.suite in ("cursor", "all"):
                parser.error("cursor probes need at least two elements")
            if size < 3 and args.suite == "overwrite":
                parser.error("overwrite probes need at least three elements")
            if size < 4 and args.suite == "filter-sum":
                parser.error("filter-sum needs at least four elements")
            for suite, case in cases(args.suite, size):
                if suite == "framework" and args.rounds is None:
                    parser.error("specify --rounds for framework probes")
                rounds = args.rounds or (max(1, 1_280_000 // size) if suite == "cursor"
                                         else max(1, 50_000_000 // size))
                samples = {name: [] for name, _ in binaries}
                checksum = None
                state = None
                for trial in range(args.reps + 1):
                    offset = trial % len(binaries)
                    for name, executable in binaries[offset:] + binaries[:offset]:
                        data = run(executable, suite, case, size, rounds)
                        if checksum is None:
                            checksum, state = data["checksum"], data["state"]
                        if (data["checksum"], data["state"]) != (checksum, state):
                            raise SystemExit(f"state/checksum mismatch: {suite}/{case}/{size} {name}")
                        if trial:
                            if suite == "cursor":
                                # Report the cost per physical element visited.
                                # A sparse case skips exactly its deleted element;
                                # dense traversal visits every element.
                                visited = size - (1 if "sparse" in case else 0)
                                divisor = rounds * visited
                            else:
                                divisor = rounds
                            samples[name].append(data["ns"] / divisor)
                            if trial_file:
                                json.dump({"suite": suite, "case": case, "size": size,
                                           "rounds": rounds, "trial": trial, "binary": name,
                                           "ns": data["ns"], "checksum": checksum,
                                           "state": state, "sha256": binary_sha[name]}, trial_file)
                                trial_file.write("\n")
                unit = {"cursor": "ns/visited-element", "framework": "ns/call"}.get(suite, "ns/exit")
                values = "".join(f" {name}_{unit}={statistics.median(samples[name]):.1f}"
                                 for name, _ in binaries)
                print(f"{suite}/{case} size={size} rounds={rounds} checksum={checksum}{values}")
    finally:
        if trial_file:
            trial_file.close()
    print(f"reference_sha256={hashlib.sha256(REF_PHP.read_bytes()).hexdigest()}")


if __name__ == "__main__":
    main()
