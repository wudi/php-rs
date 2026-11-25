#!/usr/bin/env python3
"""Per-opcode benchmark: php-rs vs reference php, ns of CPU per loop iteration.

Usage: tests/bench/run.py [-r REPS] [-k] [name ...]
  -r N  best-of-N runs (default 5)
  -k    php-rs only (skip the reference)
  PHP_RS / REF_PHP override the candidate / reference executables.

Each benchmark times only its own loop with hrtime() and prints ns/iteration,
so process startup and the (loaded) machine's scheduling noise drop out; we
still take the best of N runs of the whole process.
"""
import os
import re
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
BIN = os.environ.get("PHP_RS", os.path.join(ROOT, "target/release/php-rs"))
REF = os.environ.get("REF_PHP", "/opt/homebrew/bin/php")
REPS = 5
REF_ON = True

args = sys.argv[1:]
names = []
while args:
    a = args.pop(0)
    if a == "-r":
        REPS = int(args.pop(0))
    elif a == "-k":
        REF_ON = False
    else:
        names.append(a)

CASES = [
    "empty_loop", "arith_loop", "func_call", "array_access",
    "string_concat", "method_call", "prop_access", "foreach_loop",
    "builtin_call", "count_call", "gc_cycles", "array_write", "prop_write", "frame_local_write", "reference_array_write",
    "static_prop_write", "temporary_array_write", "prop_dimension_write", "dynamic_prop_write",
]
if names:
    CASES = names


def run_once(cmd):
    p = subprocess.run(cmd, capture_output=True, text=True)
    m = re.search(r"^([0-9.]+)$", p.stdout.strip().splitlines()[-1]) if p.stdout.strip() else None
    return float(m.group(1)) if m else None


def best(cmd, reps):
    vals = [v for v in (run_once(cmd) for _ in range(reps)) if v is not None]
    return min(vals) if vals else float("nan")


print(f"{'benchmark':<16}{'rs_ns/op':>11}{'php_ns/op':>11}{'ratio':>8}")
for name in CASES:
    path = os.path.join(ROOT, "tests/bench", name + ".php")
    rs = best([BIN, "--run", path], REPS)
    us = best([REF, "-n", path], REPS) if REF_ON else float("nan")
    if REF_ON:
        print(f"{name:<16}{rs:>11.2f}{us:>11.2f}{rs/us:>8.1f}")
    else:
        print(f"{name:<16}{rs:>11.2f}{'-':>11}{'-':>8}")
