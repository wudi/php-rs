#!/usr/bin/env python3
"""Per-opcode benchmark: php-rs vs reference php, ns per loop iteration.

Usage: tests/bench/run.py [-r REPS] [-k] [--interpreter-only] [name ...]
  -r N  best-of-N runs (default 5)
  -k    php-rs only (skip the reference)
  --interpreter-only  disable accelerators, use the pinned reference by default,
                      alternate execution order and take medians after warmup
  PHP_RS / REF_PHP override the candidate / reference executables.

Each benchmark times its own loop with hrtime() and prints ns/iteration.
Use the framework runner for workloads that also verify checksums against PHP.
"""
import math
import os
import re
import statistics
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
BIN = os.environ.get("PHP_RS", os.path.join(ROOT, "target/release/php-rs"))
REF = os.environ.get("REF_PHP", os.path.join(ROOT, "target/php-reference-8.5.14-dev/sapi/cli/php"))
REPS = 5
REF_ON = True
PLAIN = False

args = sys.argv[1:]
names = []
while args:
    a = args.pop(0)
    if a == "-r":
        REPS = int(args.pop(0))
    elif a == "-k":
        REF_ON = False
    elif a == "--interpreter-only":
        PLAIN = True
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
    result = float(m.group(1)) if m and not p.returncode else None
    if PLAIN and (result is None or not math.isfinite(result) or result <= 0):
        raise RuntimeError(f"invalid benchmark result from {cmd}: {p.stdout[-500:]}{p.stderr[-500:]}")
    return result


def best(cmd, reps):
    vals = [v for v in (run_once(cmd) for _ in range(reps)) if v is not None]
    return min(vals) if vals else float("nan")


def interpreter_medians(commands, path):
    samples = {name: [] for name in commands}
    for trial in range(REPS + 1):
        for name in reversed(commands) if trial % 2 else commands:
            result = run_once([*commands[name], path])
            if trial:
                samples[name].append(result)
    return {name: statistics.median(times) for name, times in samples.items()}


if PLAIN:
    # Isolated Python (-I) omits the script directory from the import path.
    sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
    from frameworks import interpreter_commands
    if REPS < 1:
        sys.exit("at least one measured run is required")
    prefixes = interpreter_commands(reference=REF_ON)

width = max(16, max(map(len, CASES)) + 1)
print(f"{'benchmark':<{width}}{'rs_ns/op':>11}{'php_ns/op':>11}{'ratio':>8}")
ratios = []
for name in CASES:
    path = os.path.join(ROOT, "tests/bench", name + ".php")
    if PLAIN:
        row = interpreter_medians(prefixes, path)
        rs, us = row["php-rs"], row.get("php", float("nan"))
    else:
        rs = best([BIN, "--run", path], REPS)
        us = best([REF, "-n", path], REPS) if REF_ON else float("nan")
    if REF_ON:
        ratios.append(rs / us)
        print(f"{name:<{width}}{rs:>11.2f}{us:>11.2f}{rs/us:>8.1f}")
    else:
        print(f"{name:<{width}}{rs:>11.2f}{'-':>11}{'-':>8}")
if PLAIN and ratios:
    print(f"Interpreter geometric mean over {len(ratios)} benchmarks: "
          f"{statistics.geometric_mean(ratios):.3f}x PHP time")
