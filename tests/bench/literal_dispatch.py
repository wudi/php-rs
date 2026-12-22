#!/usr/bin/env python3
"""Reproducible literal-dispatch benchmark with checksum validation."""
import argparse
import hashlib
import json
import os
import re
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PINNED = ROOT / "target/php-reference-8.5.14-dev/sapi/cli/php"


def source(size, kind, keys, loops, integers=False):
    def literal(index):
        return str(index - size // 2) if integers else f"'id{index:04d}'"

    labels = ", ".join(f"{literal(i)} => {i}" for i in range(size))
    if kind == "map":
        body = f"static $m = [{labels}]; return $m[$x] ?? -1;"
    elif kind == "switch":
        cases = " ".join(f"case {literal(i)}: return {i};" for i in range(size))
        body = f"switch ($x) {{ {cases} default: return -1; }}"
    else:
        body = f"return match ($x) {{ {labels}, default => -1 }};"
    values = ",".join(literal(int(key[2:])) for key in keys)
    return ("<?php function f($x) {%s} $k=[%s];$s=0;$t=hrtime(true);"
            "for($i=0;$i<%d;$i++)$s+=f($k[$i%%count($k)]);"
            "$ns=hrtime(true)-$t;echo json_encode(['check'=>(string)$s,"
            "'loop_ns'=>$ns]),\"\\n\";" % (body, values, loops))


def probe_patterns(size):
    cycles = max(1, (17 + size - 1) // size)
    probes = size * cycles
    first = ["id0000"] * probes
    last = [f"id{size - 1:04d}"] * probes
    missing = [f"id{size + 4:04d}"] * probes
    uniform = [f"id{i % size:04d}" for i in range(probes)]
    first_count = (probes * 3) // 4
    tail = [f"id{i:04d}" for i in range(1, size)] or ["id0000"]
    skew = ["id0000"] * first_count
    skew.extend(tail[i % len(tail)] for i in range(probes - first_count))
    return {"first": first, "last": last, "missing": missing,
            "uniform": uniform, "skew": skew}


def expected_checksum(size, keys, loops):
    values = [int(key[2:]) if key.startswith("id") and int(key[2:]) < size else -1
              for key in keys]
    return str(sum(values[i % len(values)] for i in range(loops)))


def parse_args():
    parser = argparse.ArgumentParser()
    parser.add_argument("binaries", nargs="*")
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--sizes", default="4,16,64,256")
    parser.add_argument("--warmup", type=int, default=1)
    parser.add_argument("--reps", type=int, default=5)
    parser.add_argument("--loops", type=int, default=2000)
    parser.add_argument("--integers", action="store_true", help="Use signed integer labels centered on zero")
    parser.add_argument("--opcodes", action="store_true")
    parser.add_argument("--raw", type=Path, help="Write verified per-trial measurements as JSON")
    parser.add_argument("--profile-binary", type=Path,
                        help="Collect comparisons and site lookups outside timed trials")
    parser.add_argument("--interpreter-only", action="store_true")
    args = parser.parse_args()
    if args.warmup < 0 or args.reps < 1 or args.loops < 1:
        parser.error("warmup >= 0, reps/loops >= 1 required")
    return args


def target_binaries(args):
    candidates = [Path(path) for path in args.binaries]
    if not candidates:
        candidates = [ROOT / "target/release/php-rs", PINNED]
    baseline = args.baseline or Path(os.environ.get("REF_PHP", PINNED))
    entries = [("baseline", baseline)]
    entries.extend(("current" if index == 0 else
                    "pinned" if binary == PINNED else f"binary{index + 1}", binary)
                   for index, binary in enumerate(candidates))
    if not any(binary == PINNED for _, binary in entries):
        entries.append(("pinned", PINNED))
    unique = []
    for label, binary in entries:
        if binary not in [item[1] for item in unique]:
            unique.append((label, binary))
    return unique


def command_flags(args):
    if args.interpreter_only:
        return ["-n", "-d", "opcache.enable=0", "-d", "opcache.enable_cli=0",
                "-d", "opcache.jit=disable", "-d", "opcache.jit_buffer_size=0",
                "-d", "pcre.jit=0"]
    return ["-n"]


def run_binary(binary, flags, filename, expected):
    command = [str(binary), *flags, filename]
    with tempfile.TemporaryFile("w+") as output:
        started = time.perf_counter()
        with subprocess.Popen(command, stdout=output, stderr=subprocess.STDOUT) as child:
            if hasattr(os, "wait4"):
                _, status, usage = os.wait4(child.pid, 0)
                child.returncode = os.waitstatus_to_exitcode(status)
                rss = usage.ru_maxrss * (1 if sys.platform == "darwin" else 1024)
            else:
                child.wait()
                rss = None
        wall = (time.perf_counter() - started) * 1e6
        output.seek(0)
        raw = output.read().strip()
        if child.returncode:
            raise subprocess.CalledProcessError(child.returncode, command, raw)
    try:
        result = json.loads(raw)
    except ValueError as error:
        raise RuntimeError(f"invalid JSON from {binary}: {raw}") from error
    if result.get("check") != expected:
        raise RuntimeError(f"checksum mismatch for {binary}: got {result.get('check')}, want {expected}")
    return wall, result["loop_ns"], result["check"], rss


def profile_dispatch(binary, flags, filename, expected, loops):
    child = subprocess.run([binary, *flags, filename], capture_output=True, text=True,
                           check=True, env={**os.environ, "PHPRS_VM_PROFILE": "1"})
    if json.loads(child.stdout)["check"] != expected:
        raise ValueError("profile checksum mismatch")
    row = re.fullmatch(r"\[php-rs vm\] ((?:\w+=\d+\s*)+)", child.stderr)
    if not row:
        raise ValueError(f"unexpected diagnostics or missing vm-profile: {child.stderr!r}")
    stats = dict(item.split("=") for item in row[1].split())
    comparisons = int(stats["case_comparisons"])
    lookups = int(stats["immutable_case_lookup_attempts"])
    polls = f" idle_case_polls={stats['idle_case_polls']}" if "idle_case_polls" in stats else ""
    print(f"  profile comparisons={comparisons} lookups={lookups} "
          f"probes_per_dispatch={(comparisons + lookups) / loops:.5f}{polls}")


def opcode_metrics(binary, flags, filename):
    """Return the slots and opcode count for the benchmark's function f."""
    try:
        dump = subprocess.check_output(
            [str(binary), *flags, "--opcodes", filename],
            text=True,
            stderr=subprocess.STDOUT,
        )
    except (OSError, subprocess.CalledProcessError) as error:
        raise RuntimeError(f"unable to read --opcodes from php-rs binary {binary}: {error}") from error
    header = re.search(r"^f \([^\n]*\) .*?\bslots=(\d+)\s*$", dump, re.MULTILINE)
    if header is None:
        raise RuntimeError(f"--opcodes output from {binary} has no function f header with slots: {dump!r}")
    start = header.end()
    following = re.search(r"^[^\s\n].*\n", dump[start:], re.MULTILINE)
    body = dump[start:] if following is None else dump[start:start + following.start()]
    opcodes = re.findall(r"^\s+\d+\s+L\d+\s+\S+", body, re.MULTILINE)
    if not opcodes:
        raise RuntimeError(f"--opcodes output from {binary} has no opcode lines for function f")
    return int(header.group(1)), len(opcodes)


def report(size, name, kind, targets, results, checksum, loops):
    fields = []
    for label, _ in targets:
        walls = [item[0] for item in results[label]]
        dispatches = [item[1] / loops for item in results[label]]
        median = statistics.median(dispatches)
        mad = statistics.median(abs(value - median) for value in dispatches)
        peaks = [item[2] for item in results[label] if item[2] is not None]
        rss = int(statistics.median(peaks)) if peaks else "unavailable"
        fields.append(f"{label}=check:{checksum} wall_us:{statistics.median(walls):.2f} "
                      f"median_ns_per_dispatch:{median:.2f} mad_ns_per_dispatch:{mad:.2f} peak_rss_bytes:{rss}")
    print(size, name, kind, *fields)


def main():
    args = parse_args()
    targets = target_binaries(args)
    flags = command_flags(args)
    records = []
    if args.raw:
        binaries = {label: hashlib.sha256(path.read_bytes()).hexdigest() for label, path in targets}
    for size in map(int, args.sizes.split(",")):
        if size < 1:
            raise ValueError("sizes must be positive")
        for name, keys in probe_patterns(size).items():
            expected = expected_checksum(size, keys, args.loops)
            for kind in ("match", "switch", "map"):
                with tempfile.NamedTemporaryFile("w", suffix=".php") as script:
                    script.write(source(size, kind, keys, args.loops, args.integers))
                    script.flush()
                    results = {label: [] for label, _ in targets}
                    actual_checks = set()
                    for trial in range(args.warmup + args.reps):
                        order = list(reversed(targets)) if trial % 2 else targets
                        for label, binary in order:
                            wall, loop_ns, actual_check, rss = run_binary(binary, flags, script.name, expected)
                            actual_checks.add(actual_check)
                            if trial >= args.warmup:
                                results[label].append((wall, loop_ns, rss))
                    if len(actual_checks) != 1:
                        raise RuntimeError("inconsistent checksum within batch")
                    if args.raw:
                        records.append({"size": size, "distribution": name, "operation": kind,
                                        "checksum": expected, "samples": results})
                    report(size, name, kind, targets, results, expected, args.loops)
                    if args.profile_binary and kind != "map":
                        profile_dispatch(args.profile_binary, flags, script.name, expected, args.loops)
                    if args.opcodes:
                        metrics = []
                        for label, binary in targets:
                            # The native PHP reference has no php-rs --opcodes mode.
                            if binary.resolve() == PINNED.resolve():
                                continue
                            slots, opcodes = opcode_metrics(binary, flags, script.name)
                            metrics.append(f"{label}=slots:{slots} ops:{opcodes}")
                        if not metrics:
                            raise RuntimeError("--opcodes requires at least one php-rs executable")
                        print("  opcodes", kind, *metrics, "literals=", size, "probes=", len(keys))
    if args.raw:
        args.raw.write_text(json.dumps({
            "binaries_sha256": binaries, "flags": flags, "integer_labels": args.integers,
            "loops": args.loops, "warmup": args.warmup, "reps": args.reps,
            "sample_fields": ["wall_us", "loop_ns", "peak_rss_bytes"], "cases": records,
        }, indent=2) + "\n")


if __name__ == "__main__":
    main()
