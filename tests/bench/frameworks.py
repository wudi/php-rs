#!/usr/bin/env python3
"""Real-framework CLI benchmark: php-rs vs the pinned reference PHP.

Compare a saved optimized build with the current one using
python3 -I tests/bench/frameworks.py -r 7 --jit-only --baseline /path/to/php-rs

Each workload in tests/bench/frameworks/*.php times its own steady-state loop
with hrtime() and prints {"ms": ..., "check": ...}. The runner reports the
median of REPS runs per interpreter and fails when a check differs from the
reference, so a speedup that changes output is never reported as a win.

Workloads load third-party code from PHPRS_CORPORA (default
target/lsp-corpora): composer-demo/vendor (Symfony demo dependencies),
laravel/src and wordpress/wp-includes. A workload whose corpus is missing is
reported as skipped. PHP_RS and REF_PHP override the executables.
"""
import argparse
import json
import math
import os
import statistics
import subprocess
import sys
import tempfile
import time

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
DIR = os.path.join(ROOT, "tests/bench/frameworks")
PHP_RS = os.environ.get("PHP_RS", os.path.join(ROOT, "target/release/php-rs"))
REF_PHP = os.environ.get("REF_PHP", os.path.join(ROOT, "target/php-reference-8.5.14-dev/sapi/cli/php"))
CORPORA = os.environ.get("PHPRS_CORPORA", os.path.join(ROOT, "target/lsp-corpora"))

NEEDS = {
    "laravel_collections": "laravel/src",
    "wordpress_html_and_hooks": "wordpress/wp-includes",
}


def parse_result(cmd, status, stdout, stderr):
    lines = stdout.strip().splitlines()
    if status != 0 or not lines:
        raise RuntimeError(f"{' '.join(cmd)} exited {status}\n{stdout[-2000:]}{stderr[-2000:]}")
    data = json.loads(lines[-1])
    if not math.isfinite(data["ms"]) or data["ms"] <= 0:
        raise RuntimeError(f"invalid elapsed time from {cmd[0]}: {data['ms']}")
    return data["ms"], data["check"]


def run_once(cmd):
    p = subprocess.run(cmd, capture_output=True, text=True, env={**os.environ, "PHPRS_CORPORA": CORPORA})
    return parse_result(cmd, p.returncode, p.stdout, p.stderr)


def profile(name, commands, directory):
    """Keep sampled executions separate from the timing table."""
    _, expected = run_once(commands["php"])
    delay, seconds = 0.2, 4
    for mode, cmd in commands.items():
        if mode == "php":
            continue
        path = os.path.join(directory, f"{name}.{mode}.sample")
        env = {**os.environ, "PHPRS_CORPORA": CORPORA}
        # A workload that prints warnings must not block on a full pipe while sampled.
        with tempfile.TemporaryFile("w+") as out, tempfile.TemporaryFile("w+") as err:
            with subprocess.Popen(cmd, stdout=out, stderr=err, env=env) as process:
                try:
                    time.sleep(delay)
                    if process.poll() is None:
                        subprocess.run(
                            ["/usr/bin/sample", str(process.pid), str(seconds), "1", "-file", path],
                            check=True, timeout=60,
                        )
                    status = process.wait()
                finally:
                    if process.poll() is None:
                        process.kill()
            out.seek(0)
            err.seek(0)
            ms, check = parse_result(cmd, status, out.read(), err.read())
        if json.dumps(check) != json.dumps(expected):
            raise RuntimeError(f"{mode} check {check!r} != PHP {expected!r}")
        if ms < (delay + seconds) * 1000 or not os.path.isfile(path) or not os.path.getsize(path):
            raise RuntimeError(f"{mode} did not cover the sample window, increase --iterations")
    with open(os.path.join(directory, f"{name}.json"), "w") as output:
        json.dump({"commands": commands, "corpora": CORPORA, "check": expected}, output, indent=2)
    print(f"{name} profiles checked against PHP in {directory}", flush=True)


def measure(commands, reps):
    samples = {name: [] for name in commands}
    expected = None
    for iteration in range(reps + 1):
        for name in reversed(commands) if iteration % 2 else commands:
            ms, check = run_once(commands[name])
            encoded = json.dumps(check)
            if iteration == 0 and name == "php":
                expected = encoded
            elif encoded != expected:
                raise RuntimeError(f"{name} check {encoded} != PHP warmup {expected}")
            if iteration:
                samples[name].append(ms)
    return {name: statistics.median(times) for name, times in samples.items()}


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__)
    operation = parser.add_mutually_exclusive_group()
    operation.add_argument("-r", type=int, help="measured runs after warmup (default 3)")
    operation.add_argument("--profile-dir", help="sample each php-rs build once on macOS in a new directory")
    parser.add_argument("--iterations", type=int, help="override the loop count inside each workload")
    parser.add_argument("--baseline", help="saved php-rs executable")
    parser.add_argument("--json", help="write per-workload medians in milliseconds")
    selection = parser.add_mutually_exclusive_group()
    selection.add_argument("--no-jit-only", action="store_true")
    selection.add_argument("--jit-only", action="store_true")
    parser.add_argument("names", nargs="*")
    args = parser.parse_args(argv)
    if args.r is not None and args.r < 1:
        parser.error("at least one measured run is required")
    if args.iterations is not None and args.iterations < 1:
        parser.error("--iterations must be positive")
    cases = sorted(f[:-4] for f in os.listdir(DIR) if f.endswith(".php"))
    unknown = set(args.names) - set(cases)
    if unknown:
        parser.error("unknown workloads: " + ", ".join(sorted(unknown)))
    if args.names:
        cases = [c for c in cases if c in args.names]

    modes = []
    if not args.jit_only:
        modes.append("no-jit")
    if not args.no_jit_only:
        modes.append("jit")
    head = f"{'workload (ms)':30}{'php':>9}"
    for mode in modes:
        if args.baseline:
            head += f"{'old ' + mode:>13}"
        head += f"{mode:>10}{'x php':>9}"
        if args.baseline:
            head += f"{'change':>10}"
    if args.profile_dir:
        if sys.platform != "darwin" or not args.iterations or args.json:
            parser.error("--profile-dir requires macOS and --iterations, and excludes --json")
        try:
            os.makedirs(args.profile_dir)
        except FileExistsError:
            parser.error("--profile-dir must name a new directory")
    else:
        print(head)
        print("-" * len(head))
    results, failed, profiled = {}, False, False
    for name in cases:
        need = NEEDS.get(name, "composer-demo/vendor")
        if not os.path.isdir(os.path.join(CORPORA, need)):
            print(f"{name:30} skipped: missing {os.path.join(CORPORA, need)}")
            continue
        path = os.path.join(DIR, name + ".php")
        workload = [path]
        if args.iterations is not None:
            workload.append(str(args.iterations))
        commands = {"php": [REF_PHP, "-n", *workload]}
        for mode in modes:
            flags = ["-n", "--no-jit"] if mode == "no-jit" else ["-n"]
            if args.baseline:
                commands["baseline-" + mode] = [args.baseline, *flags, *workload]
            commands[mode] = [PHP_RS, *flags, *workload]
        try:
            if args.profile_dir:
                profile(name, commands, args.profile_dir)
                profiled = True
                continue
            row = measure(commands, args.r or 3)
            results[name] = row
            line = f"{name:30}{row['php']:9.2f}"
            for mode in modes:
                if args.baseline:
                    line += f"{row['baseline-' + mode]:13.2f}"
                line += f"{row[mode]:10.2f}{row[mode] / row['php']:8.2f}x"
                if args.baseline:
                    line += f"{row[mode] / row['baseline-' + mode] - 1:+10.2%}"
            print(line, flush=True)
        except Exception as e:  # report every workload, then fail
            failed = True
            print(f"{name:30} FAILED: {e}")
    if args.profile_dir and not profiled and not failed:
        print("No workloads available to profile", file=sys.stderr)
        return 1
    if results and not failed:
        for mode in modes:
            ratio = statistics.geometric_mean(r[mode] / r["php"] for r in results.values())
            summary = f"{mode} geometric mean over {len(results)} workloads: {ratio:.3f}x PHP time"
            if args.baseline:
                change = statistics.geometric_mean(
                    r[mode] / r["baseline-" + mode] for r in results.values()
                ) - 1
                summary += f", {change:+.2%} vs baseline"
            print(summary)
    if args.json:
        with open(args.json, "w") as f:
            json.dump(results, f, indent=2, sort_keys=True)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
