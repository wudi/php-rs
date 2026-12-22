#!/usr/bin/env python3
"""Reproduce launch-size timing bands for native-layout experiments.

This is deliberately a fresh-process measurement.  It scans either an
environment variable or argv padding, runs the packed integer-read and the
PHP-Parser workloads, and reports median, slowest/typical ratio and the
contiguous worst band.  PHP is always invoked with ``-n``.  ``PHPRS_CORPORA``
is inherited (and printed) so parser runs are reproducible.

Example (small smoke run)::
  python3 -I tests/bench/native_launch_sweep.py --reps 2 --sizes 0,256,512
"""
import argparse
import json
import hashlib
import os
from pathlib import Path
import statistics
import subprocess
import sys
import random

ROOT = Path(__file__).resolve().parents[2]
INT_SCRIPT = ROOT / "tests/bench/dimension_reads.php"
PARSER_SCRIPT = ROOT / "tests/bench/frameworks/nikic_php_parser.php"


def timed_metric(result, script):
    """Return the measured pass, using the same metric for sweeps and confirms."""
    if script == INT_SCRIPT:
        return float(result["ns_per_iteration"])
    passes = result.get("passes_ms")
    # The parser benchmark deliberately runs a cold pass followed by the
    # measured warm pass.  Never accidentally time the aggregate/first pass
    # when adding another caller (the worker benchmark uses this contract too).
    if not isinstance(passes, list) or len(passes) != 2:
        raise ValueError("PHP-Parser did not return exactly two timed passes")
    return float(passes[1])

def sha256_file(path):
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def summarize_raw(path):
    """Summarize a saved run without needing its binaries or corpus."""
    raw = json.loads(path.read_text())
    config = raw.get("config", {})
    reps = config.get("reps")
    sizes = config.get("report_sizes_sorted", config.get("sizes"))
    if not isinstance(reps, int) or reps < 1 or not isinstance(sizes, list):
        raise ValueError("raw file lacks integer config.reps and config.sizes")
    if "ordinary_launch" not in config:
        print("Legacy ordinary samples may include an empty ZZPAD variable.", file=sys.stderr)
    for workload, data in raw.get("workloads", {}).items():
        samples = data.get("samples", [])
        ordinary = {}
        points = {}
        confirmations = {}
        units = {}
        checks = {}
        for row in samples:
            label = row.get("label", row.get("binary"))
            if label is None or "metric" not in row:
                raise ValueError(f"{workload}: malformed sample")
            unit = row.get("unit")
            if unit is not None:
                units.setdefault(label, set()).add(unit)
            if row.get("confirmation"):
                confirmations.setdefault(label, {}).setdefault(int(row["padding"]), []).append(float(row["metric"]))
            elif row.get("ordinary"):
                ordinary.setdefault(label, []).append(float(row["metric"]))
            else:
                size = int(row["padding"])
                points.setdefault(label, {}).setdefault(size, []).append(float(row["metric"]))
                if "checksum" in row:
                    checks.setdefault((label, size), set()).add(str(row["checksum"]))
        if not points:
            raise ValueError(f"{workload}: no sweep samples")
        labels = sorted(points)
        for label in labels:
            if units.get(label) and len(units[label]) != 1:
                raise ValueError(f"{workload}/{label}: mixed units")
            missing = [size for size in sizes if len(points[label].get(int(size), [])) != reps]
            if missing:
                raise ValueError(f"{workload}/{label}: expected {reps} samples per size; bad sizes {missing[:8]}")
            bad_checks = [size for size in sizes if len(checks.get((label, int(size)), set())) > 1]
            if bad_checks:
                raise ValueError(f"{workload}/{label}: checksum mismatch at sizes {bad_checks[:8]}")
            if label not in ordinary or len(ordinary[label]) != reps:
                raise ValueError(f"{workload}/{label}: expected {reps} ordinary samples")
        for label in labels:
            medians = {int(size): statistics.median(points[label][int(size)]) for size in sizes}
            typical = statistics.median(medians.values())
            worst_size, worst = max(medians.items(), key=lambda item: item[1])
            peak = confirmations.get(label, {}).get(worst_size, [])
            if not peak:
                # Older raw files stored confirmation medians only in summary.
                peak = [data.get("summary", {}).get("confirmation", {}).get(label, {}).get(str(worst_size), {}).get("median")]
                peak = [x for x in peak if x is not None]
            result = {"ordinary_median": statistics.median(ordinary[label]),
                      "typical": typical, "worst_size": worst_size, "worst": worst,
                      "worst_over_typical": worst / typical, "peak_confirmation_median":
                      statistics.median(peak) if peak else None}
            print(f"{workload} {label} ordinary_median={result['ordinary_median']:.3f} "
                  f"typical={typical:.3f} worst_offset={worst_size} worst={worst:.3f} "
                  f"worst/typical={result['worst_over_typical']:.3f} "
                  f"peak_confirmation_median={result['peak_confirmation_median']}")


def invoke(binary, script, args, padding, axis, corpora):
    command = [str(binary), "-n", "-d", "opcache.enable=0", "-d",
               "opcache.enable_cli=0", "-d", "opcache.jit=disable", "-d",
               "opcache.jit_buffer_size=0", "-d", "pcre.jit=0", str(script), *args]
    env = os.environ.copy()
    for key in list(env):
        if key.startswith("PHPRS_") or key == "ZZPAD":
            env.pop(key, None)
    if corpora:
        env["PHPRS_CORPORA"] = corpora
    env["PHPRS_BENCH_WARM"] = "1" if script == PARSER_SCRIPT else "0"
    # Even an empty variable or argument moves the launch stack. Only the
    # separate ordinary group omits it. Keep zero as an actual sweep point.
    if padding is not None:
        if axis == "argv":
            command.append("x" * padding)
        else:
            env["ZZPAD"] = "x" * padding
    if script == INT_SCRIPT:
        env["PHPRS_BENCH_RESULT"] = "1"
    proc = subprocess.run(command, env=env, capture_output=True, text=True)
    if proc.returncode:
        raise RuntimeError(f"{binary} failed at size {padding}: {proc.stderr[-1000:]}")
    lines = proc.stdout.strip().splitlines()
    if script == INT_SCRIPT:
        try:
            result = json.loads(lines[-1])
            check = result["sum"]
            wall = timed_metric(result, script)
        except (IndexError, KeyError, TypeError, ValueError, json.JSONDecodeError) as exc:
            raise RuntimeError(f"bad integer result from {binary}: {proc.stdout[-1000:]}") from exc
    else:
        try:
            result = json.loads(lines[-1])
            check = result["check"]
            wall = timed_metric(result, script)
        except (IndexError, KeyError, TypeError, ValueError, json.JSONDecodeError) as exc:
            raise RuntimeError(f"bad parser result from {binary}: {proc.stdout[-1000:]}") from exc
    return wall, check, {
        "binary": str(binary), "script": str(script), "args": args,
        "axis": axis, "padding": padding,
        "argv_padding_bytes": padding if axis == "argv" and padding is not None else 0,
        "env_padding_bytes": len(env.get("ZZPAD", "")),
        "has_zzpad": "ZZPAD" in env,
        "unit": "ns/iter" if script == INT_SCRIPT else "ms",
        "returncode": proc.returncode,
        "stdout_sha256": hashlib.sha256(proc.stdout.encode()).hexdigest(),
        "stderr_sha256": hashlib.sha256(proc.stderr.encode()).hexdigest(),
    }


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--reps", type=int, default=5, help="measured fresh processes per point")
    p.add_argument("--sizes", default=None, help="manual sizes; bypass protocol sweep")
    p.add_argument("--protocol", choices=("sweep", "smoke"), default="sweep")
    p.add_argument("--axis", choices=("env", "argv"), default="env")
    p.add_argument("--integer-mode", default="packed")
    p.add_argument("--integer-only", action="store_true", help="Run the isolated integer control without the parser corpus")
    p.add_argument("--parser-iterations", type=int, default=1)
    p.add_argument("--baseline", type=Path)
    p.add_argument("--variant", action="append", nargs=2, metavar=("LABEL", "BINARY"),
                   default=[], help="Include another isolated build in the same sweep")
    p.add_argument("--raw", type=Path, help="write every sample and checksums as JSON")
    p.add_argument("--summarize", type=Path, metavar="RAW.json",
                   help="summarize an existing raw file without running PHP")
    p.add_argument("--confirm", action="store_true",
                   help="repeat coarse peak neighborhood independently")
    p.add_argument("--php-rs", type=Path, default=Path(os.environ.get("PHP_RS", ROOT / "target/release/php-rs")))
    p.add_argument("--ref-php", type=Path, default=Path(os.environ.get("REF_PHP", ROOT / "target/php-reference-8.5.14-dev/sapi/cli/php")))
    args = p.parse_args()
    if args.summarize:
        try:
            summarize_raw(args.summarize)
        except (OSError, ValueError, json.JSONDecodeError) as exc:
            p.error(str(exc))
        return
    if args.reps < 1:
        p.error("--reps must be positive")
    if args.sizes:
        sizes = [int(x) for x in args.sizes.split(",") if x.strip()]
    elif args.protocol == "sweep":
        rng = random.Random(0x4E31)
        sizes = list(range(0, 128 * 128, 128))
        rng.shuffle(sizes)
    else:
        sizes = [0, 128]
    corpora = os.environ.get("PHPRS_CORPORA", str(ROOT / "target/lsp-corpora"))
    corpus_root = Path(corpora)
    if not args.integer_only and not (corpus_root / "composer-demo/vendor/autoload.php").is_file():
        p.error(f"PHPRS_CORPORA lacks composer-demo/vendor/autoload.php: {corpus_root}")
    binaries = [("php-rs", args.php_rs), ("php", args.ref_php)]
    if args.baseline:
        binaries.insert(1, ("baseline", args.baseline))
    for label, path in args.variant:
        if not label.strip() or any(label == existing for existing, _ in binaries):
            p.error(f"expected a distinct, nonempty variant label, got {label!r}")
        binaries.append((label, Path(path)))
    print(f"axis={args.axis} reps={args.reps} sizes={sizes} PHPRS_CORPORA={corpora}")
    raw = {"config": {"axis": args.axis, "reps": args.reps, "sizes": sizes,
                       "report_sizes_sorted": sorted(sizes), "confirm": args.confirm,
                       "ordinary_launch": "no ZZPAD or padding argument",
                       "corpora": corpora, "integer_mode": args.integer_mode,
                       "parser_iterations": args.parser_iterations,
                       "ini": "-n -d opcache.enable=0 -d opcache.enable_cli=0 -d opcache.jit=disable -d opcache.jit_buffer_size=0 -d pcre.jit=0",
                       "warm_parser_second_pass": True,
                       "scripts_sha256": {"integer": sha256_file(INT_SCRIPT),
                                          "PHP-Parser": sha256_file(PARSER_SCRIPT)},
                       "binaries_sha256": {label: sha256_file(binary)
                                           for label, binary in binaries}}, "workloads": {}}
    workloads = (
        ("integer", INT_SCRIPT, [args.integer_mode]),
        ("PHP-Parser", PARSER_SCRIPT, [str(args.parser_iterations)]),
    )
    if args.integer_only:
        workloads = workloads[:1]
        raw["config"]["warm_parser_second_pass"] = False
        del raw["config"]["scripts_sha256"]["PHP-Parser"]
    for workload, script, child_args in workloads:
        checks = {}
        rows = {}
        ordinary = {}
        raw["workloads"][workload] = {"samples": [], "checksums": {}}
        for label, binary in binaries:
            rows[label] = []
            ordinary[label] = [invoke(binary, script, child_args, None, args.axis, corpora)
                               for _ in range(args.reps)]
            raw["workloads"][workload]["samples"].extend(
                {**meta, "label": label, "metric": metric, "checksum": check,
                 "ordinary": True}
                for metric, check, meta in ordinary[label])
            for size in sizes:
                samples = [invoke(binary, script, child_args, size, args.axis, corpora) for _ in range(args.reps)]
                checks.setdefault(size, {}).setdefault(label, set()).update(item[1] for item in samples)
                rows[label].append(statistics.median(item[0] for item in samples))
                raw["workloads"][workload]["samples"].extend(
                    {**meta, "label": label, "metric": metric, "checksum": check}
                    for metric, check, meta in samples)
        for size in sizes:
            expected = checks[size][binaries[0][0]]
            if len(expected) != 1 or any(checks[size][label] != expected for label, _ in binaries):
                raise RuntimeError(f"checksum mismatch at launch size {size}: {checks[size]}")
        raw["workloads"][workload]["checksums"] = {
            str(size): {label: sorted(checks[size][label], key=str) for label, _ in binaries}
            for size in sizes}
        ordinary_checks = {label: {item[1] for item in ordinary[label]} for label, _ in binaries}
        expected = ordinary_checks[binaries[0][0]]
        if len(expected) != 1 or any(values != expected for values in ordinary_checks.values()):
            raise RuntimeError(f"ordinary checksum mismatch: {ordinary_checks}")
        raw["workloads"][workload]["ordinary_checksums"] = {
            label: sorted(values, key=str) for label, values in ordinary_checks.items()}
        unit = "ns/iter" if workload == "integer" else "ms"
        ordered_sizes = sorted(sizes)
        by_size = {size: i for i, size in enumerate(sizes)}
        print(f"{workload} (unit={unit}; band rule: contiguous median points >=95% of worst; "
              "ties choose the widest, then slowest component)")
        for label, _ in binaries:
            med = statistics.median(rows[label]); hi = max(rows[label])
            ordinary_med = statistics.median(item[0] for item in ordinary[label])
            print(f"  {label}: ordinary_median={ordinary_med:.3f}{unit} "
                  f"sweep_median={med:.3f}{unit} worst={hi:.3f}{unit} worst/typical={hi/med:.3f}")
        values = " ".join(
            f"{size}:{','.join(f'{rows[label][by_size[size]]:.3f}' for label, _ in binaries)}"
            for size in ordered_sizes
        )
        print(f"size_{unit.replace('/', '_')}", values)
        values = " ".join(f"{label}:{statistics.median(x[0] for x in ordinary[label]):.3f}"
                          for label, _ in binaries)
        print(f"ordinary_{unit.replace('/', '_')}", values)
        bands = {}
        for label, _ in binaries:
            ordered_values = [rows[label][by_size[size]] for size in ordered_sizes]
            worst = max(ordered_values); threshold = worst * .95
            components = []
            start = None
            for i, value in enumerate(ordered_values + [0]):
                if i < len(ordered_values) and value >= threshold:
                    start = i if start is None else start
                elif start is not None:
                    components.append((start, i - 1)); start = None
            best = max(components,
                       key=lambda ab: (ab[1] - ab[0], max(ordered_values[ab[0]:ab[1] + 1])),
                       default=None)
            band = ordered_sizes[best[0]:best[1] + 1] if best else []
            width = band[-1] - band[0] if band else 0
            typical = statistics.median(item[0] for item in ordinary[label])
            bands[label] = {"rule": "contiguous sorted-size median >=95% of worst",
                            "worst": worst, "worst_size": ordered_sizes[ordered_values.index(worst)],
                            "ordinary_median": typical, "band": band, "width": width}
            print(f"  {label} reproducible_slowest_band={band} width={width} "
                  f"worst_size={bands[label]['worst_size']} worst/ordinary_typical={worst/typical:.3f}")
            if args.baseline and label == "php-rs":
                base = statistics.median(item[0] for item in ordinary["baseline"])
                print(f"  ordinary_regression_vs_baseline={typical/base:.3f}x")
        raw["workloads"][workload]["summary"] = {
            "ordered_sizes": ordered_sizes, "bands": bands,
            "ordinary": {label: statistics.median(item[0] for item in ordinary[label])
                          for label, _ in binaries}}
        if args.confirm:
            confirmations = {}
            confirmation_sizes = {bands[label]["worst_size"] for label, _ in binaries}
            if 0 in sizes:
                confirmation_sizes.add(0)
            for label, binary in binaries:
                confirmations[label] = {}
                for confirm_size in sorted(confirmation_sizes):
                    confirmation = [invoke(binary, script, child_args, confirm_size,
                                           args.axis, corpora) for _ in range(args.reps)]
                    if any(check != next(iter(expected)) for _, check, _ in confirmation):
                        raise RuntimeError(f"confirmation checksum mismatch at {confirm_size}")
                    confirmations[label][str(confirm_size)] = {
                        "median": statistics.median(x[0] for x in confirmation),
                        "samples": [x[0] for x in confirmation]}
                    raw["workloads"][workload]["samples"].extend(
                        {**meta, "label": label, "metric": metric, "checksum": check,
                         "confirmation": True}
                        for metric, check, meta in confirmation)
            raw["workloads"][workload]["summary"]["confirmation"] = confirmations
    if args.raw:
        args.raw.parent.mkdir(parents=True, exist_ok=True)
        args.raw.write_text(json.dumps(raw, indent=2, sort_keys=True) + "\n")
        print(f"raw={args.raw} raw_sha256={hashlib.sha256(args.raw.read_bytes()).hexdigest()}")


if __name__ == "__main__":
    main()
