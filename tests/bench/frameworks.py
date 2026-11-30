#!/usr/bin/env python3
"""Real-framework CLI benchmark: php-rs vs the pinned reference PHP.

Usage: python3 -I tests/bench/frameworks.py [-r REPS] [--no-jit-only] [--json OUT] [name ...]

Each workload in tests/bench/frameworks/*.php times its own steady-state loop
with hrtime() and prints {"ms": ..., "check": ...}. The runner reports the
median of REPS runs per interpreter and fails when a check differs from the
reference, so a speedup that changes output is never reported as a win.

Workloads load third-party code from PHPRS_CORPORA (default
target/lsp-corpora): composer-demo/vendor (Symfony demo dependencies),
laravel/src and wordpress/wp-includes. A workload whose corpus is missing is
reported as skipped. PHP_RS and REF_PHP override the executables.
"""
import json
import os
import statistics
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
DIR = os.path.join(ROOT, "tests/bench/frameworks")
PHP_RS = os.environ.get("PHP_RS", os.path.join(ROOT, "target/release/php-rs"))
REF_PHP = os.environ.get("REF_PHP", os.path.join(ROOT, "target/php-reference-8.5.14-dev/sapi/cli/php"))
CORPORA = os.environ.get("PHPRS_CORPORA", os.path.join(ROOT, "target/lsp-corpora"))

NEEDS = {
    "laravel_collections": "laravel/src",
    "wordpress_html_and_hooks": "wordpress/wp-includes",
}


def run_once(cmd):
    p = subprocess.run(cmd, capture_output=True, text=True, env={**os.environ, "PHPRS_CORPORA": CORPORA})
    lines = p.stdout.strip().splitlines()
    if p.returncode != 0 or not lines:
        raise RuntimeError(f"{' '.join(cmd)} exited {p.returncode}\n{p.stdout[-2000:]}{p.stderr[-2000:]}")
    data = json.loads(lines[-1])
    return data["ms"], data["check"]


def median_run(cmd, reps):
    times, checks = [], set()
    for _ in range(reps):
        ms, check = run_once(cmd)
        times.append(ms)
        checks.add(json.dumps(check))
    if len(checks) != 1:
        raise RuntimeError(f"unstable check across runs: {checks}")
    return statistics.median(times), checks.pop()


def main(argv):
    reps, modes, out, names = 3, ["no-jit", "jit"], None, []
    while argv:
        a = argv.pop(0)
        if a == "-r":
            reps = int(argv.pop(0))
        elif a == "--no-jit-only":
            modes = ["no-jit"]
        elif a == "--json":
            out = argv.pop(0)
        else:
            names.append(a)
    cases = sorted(f[:-4] for f in os.listdir(DIR) if f.endswith(".php"))
    if names:
        cases = [c for c in cases if c in names]

    head = f"{'workload':28s}{'php':>9s}" + "".join(f"{m:>10s}{'x php':>8s}" for m in modes)
    print(head)
    print("-" * len(head))
    results, failed = {}, False
    for name in cases:
        need = NEEDS.get(name, "composer-demo/vendor")
        if not os.path.isdir(os.path.join(CORPORA, need)):
            print(f"{name:28s} skipped: missing {os.path.join(CORPORA, need)}")
            continue
        path = os.path.join(DIR, name + ".php")
        try:
            ref_ms, ref_check = median_run([REF_PHP, "-n", path], reps)
            row = {"php": ref_ms}
            line = f"{name:28s}{ref_ms:8.1f}m"
            for mode in modes:
                cmd = [PHP_RS] + (["--no-jit"] if mode == "no-jit" else []) + [path]
                ms, check = median_run(cmd, reps)
                if check != ref_check:
                    raise RuntimeError(f"{mode} check {check} != reference {ref_check}")
                row[mode] = ms
                line += f"{ms:9.1f}m{ms / ref_ms:7.2f}x"
            results[name] = row
            print(line)
        except Exception as e:  # report every workload, then fail
            failed = True
            print(f"{name:28s} FAILED: {e}")
    if out:
        with open(out, "w") as f:
            json.dump(results, f, indent=2, sort_keys=True)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
