#!/usr/bin/env python3
"""Real-framework CLI benchmark: php-rs vs the pinned reference PHP.

Compare a saved optimized build with the current one using
python3 -I tests/bench/frameworks.py -r 7 --jit-only --baseline /path/to/php-rs
python3 -I tests/bench/frameworks.py --interpreter-only -r 9 --trials trials.json

Each workload in tests/bench/frameworks/*.php times its own steady-state loop
with hrtime() and prints {"ms": ..., "check": ...}. The runner reports the
median of REPS runs per interpreter and fails when a check differs from the
reference, so a speedup that changes output is never reported as a win.

Workloads load third-party code from PHPRS_CORPORA (default
target/lsp-corpora): composer-demo/vendor (Symfony demo dependencies),
laravel/src and wordpress/wp-includes. Missing corpora fail --matrix and
--interpreter-only runs. PHP_RS and REF_PHP override the executables.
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
    if not isinstance(data, dict) or "ms" not in data or "check" not in data:
        raise RuntimeError(f"incomplete result from {cmd[0]}: {data!r}")
    passes = data.get("passes_ms", [data["ms"]])
    if len(passes) != (2 if os.getenv("PHPRS_BENCH_WARM") == "1" else 1) or passes[-1] != data["ms"]:
        raise RuntimeError(f"unexpected timing passes from {cmd[0]}: {passes}")
    if any(not math.isfinite(ms) or ms <= 0 for ms in passes):
        raise RuntimeError(f"invalid elapsed time from {cmd[0]}: {data['ms']}")
    return data["ms"], data["check"]


def run_once(cmd):
    p = subprocess.run(cmd, capture_output=True, text=True, env={**os.environ, "PHPRS_CORPORA": CORPORA})
    return parse_result(cmd, p.returncode, p.stdout, p.stderr)


def reference_modes():
    modes = {"php": ["-n"]}
    for mode, jit in (("opcache", "off"), ("tracing", "tracing")):
        flags = ["-n", "-d", "opcache.enable=1", "-d", "opcache.enable_cli=1",
                 "-d", "opcache.jit_buffer_size=64M", "-d", f"opcache.jit={jit}"]
        probe = subprocess.run([REF_PHP, *flags, "-r",
                                "echo json_encode(opcache_get_status(false));"],
                               capture_output=True, text=True, check=True)
        status = json.loads(probe.stdout)
        if not status or not status["opcache_enabled"] or (
                bool(status.get("jit", {}).get("on")) != (mode == "tracing")):
            raise RuntimeError(f"reference did not enable requested {mode} settings")
        modes[mode] = flags
    return modes


def interpreter_commands(baseline=None, *, reference=True):
    """Use the same INI settings for all children, including profile runs."""
    flags = ["-n", "-d", "opcache.enable=0", "-d", "opcache.enable_cli=0",
             "-d", "opcache.jit=disable", "-d", "opcache.jit_buffer_size=0",
             "-d", "pcre.jit=0"]
    env = ["env", "PHPRS_JIT=0", "PHPRS_NATIVE_JIT=0", "PHP_RS_TIER2=0"]
    commands = {"php": [*env, REF_PHP, *flags]} if reference else {}
    if baseline:
        commands["baseline-no-jit"] = [*env, baseline, "--no-jit", *flags]
    commands["no-jit"] = [*env, PHP_RS, "--no-jit", *flags]
    probe = """
        if (ini_get('pcre.jit') || ini_get('opcache.enable') || ini_get('opcache.enable_cli')
            || (function_exists('opcache_get_status') && opcache_get_status(false))) {
            exit(1);
        }
        echo 'disabled';
    """
    for name, command in commands.items():
        result = subprocess.run([*command, "-r", probe], capture_output=True, text=True)
        if result.returncode or result.stdout != "disabled":
            raise RuntimeError(f"{name} failed interpreter probe: {result.stdout}{result.stderr}")
    return commands


def run_detailed(cmd):
    """Measure a single child, including startup, separately from its PHP loop."""
    with tempfile.TemporaryFile("w+") as out, tempfile.TemporaryFile("w+") as err:
        start = time.perf_counter_ns()
        with subprocess.Popen(cmd, stdout=out, stderr=err,
                              env={**os.environ, "PHPRS_CORPORA": CORPORA}) as child:
            _, status, usage = os.wait4(child.pid, 0)
            child.returncode = os.waitstatus_to_exitcode(status)
        wall_ms = (time.perf_counter_ns() - start) / 1e6
        out.seek(0)
        err.seek(0)
        stdout = out.read()
        ms, check = parse_result(cmd, child.returncode, stdout, err.read())
        passes = json.loads(stdout.strip().splitlines()[-1]).get("passes_ms", [ms])
    rss = usage.ru_maxrss * (1 if sys.platform == "darwin" else 1024)
    return ms, check, {"ms": ms, "passes_ms": passes, "wall_ms": wall_ms, "peak_rss_bytes": rss}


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


def measure(commands, reps, details=None):
    samples = {name: [] for name in commands}
    expected = None
    for iteration in range(reps + 1):
        for name in reversed(commands) if iteration % 2 else commands:
            if details is None:
                ms, check = run_once(commands[name])
            else:
                ms, check, trial = run_detailed(commands[name])
                details.setdefault(name, []).append(dict(trial, warmup=iteration == 0, check=check))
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
    parser.add_argument("--warm", action="store_true",
                        help="time a second identical loop in the same process and verify both results")
    parser.add_argument("--matrix", action="store_true",
                        help="include verified PHP OPcache and tracing modes and php-rs Tier 2")
    parser.add_argument("--trials", help="save warmup and each measured run with wall time, RSS and checksum")
    selection = parser.add_mutually_exclusive_group()
    selection.add_argument("--interpreter-only", action="store_true",
                           help="disable OPcache, VM JIT and PCRE JIT and require all selected workloads")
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

    if args.warm and args.profile_dir:
        parser.error("profile a single long loop separately from --warm")
    os.environ["PHPRS_BENCH_WARM"] = "1" if args.warm else "0"
    if args.profile_dir and (args.matrix or args.trials):
        parser.error("sample separately from --matrix and --trials")
    if args.trials and args.json and os.path.abspath(args.json) == os.path.abspath(args.trials):
        parser.error("--trials and --json require different files")
    if args.trials and not hasattr(os, "wait4"):
        parser.error("--trials requires wait4")
    if args.interpreter_only and args.matrix:
        parser.error("--interpreter-only excludes --matrix")
    if args.matrix and (sys.platform != "darwin" or os.uname().machine != "arm64"):
        parser.error("the Tier 2 comparison requires ARM64 macOS")
    refs = reference_modes() if args.matrix else {"php": ["-n"]}
    trials = {}
    modes = []
    if not args.jit_only:
        modes.append("no-jit")
    if not (args.no_jit_only or args.interpreter_only):
        modes.append("jit")
        if args.matrix:
            modes.append("tier2")
    if args.interpreter_only:
        prefixes = interpreter_commands(args.baseline)
    else:
        prefixes = {key: [REF_PHP, *flags] for key, flags in refs.items()}
        for mode in modes:
            flags = ["-n", "--no-jit"] if mode == "no-jit" else ["-n"]
            prefix = []
            if args.matrix:
                prefix = ["env", f"PHP_RS_TIER2={int(mode == 'tier2')}", "PHPRS_JIT=1"]
            if args.baseline:
                prefixes["baseline-" + mode] = [*prefix, args.baseline, *flags]
            prefixes[mode] = [*prefix, PHP_RS, *flags]
    head = f"{'workload (ms)':30}{'php':>9}"
    head += "".join(f"{ref:>10}" for ref in list(refs)[1:])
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
            failed |= args.matrix or args.interpreter_only
            continue
        path = os.path.join(DIR, name + ".php")
        workload = [path]
        if args.iterations is not None:
            workload.append(str(args.iterations))
        commands = {key: [*prefix, *workload] for key, prefix in prefixes.items()}
        try:
            if args.profile_dir:
                profile(name, commands, args.profile_dir)
                profiled = True
                continue
            details = {} if args.trials else None
            row = measure(commands, args.r or (9 if args.matrix else 3), details)
            if details is not None:
                mad = {key: statistics.median(abs(trial["ms"] - row[key]) for trial in entries
                                              if not trial["warmup"])
                       for key, entries in details.items()}
                trials[name] = {"commands": commands, "runs": details, "median_ms": row, "mad_ms": mad}
            results[name] = row
            line = f"{name:30}{row['php']:9.2f}"
            line += "".join(f"{row[ref]:10.2f}" for ref in list(refs)[1:])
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
            for ref in list(refs)[1:]:
                ratio = statistics.geometric_mean(r[mode] / r[ref] for r in results.values())
                summary += f", {ratio:.3f}x {ref}"
            print(summary)
    if args.trials:
        with open(args.trials, "w") as f:
            json.dump({"corpora": CORPORA, "warm": args.warm, "workloads": trials}, f, indent=2)
    if args.json:
        with open(args.json, "w") as f:
            json.dump(results, f, indent=2, sort_keys=True)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
