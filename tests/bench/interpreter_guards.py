#!/usr/bin/env python3
"""Small, repeatable timing harness for interpreter guard benchmarks."""
from __future__ import annotations

import argparse
import os
import statistics
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = Path(__file__).with_suffix(".php")
DEFAULT_REF = ROOT / "target/php-reference-8.5.14-dev/sapi/cli/php"
DEFAULT_RS = ROOT / "target/release/php-rs"


def parse_depths(values: list[str]) -> list[int]:
    out: list[int] = []
    seen: set[int] = set()
    for value in values:
        for part in value.split(","):
            try:
                depth = int(part)
            except ValueError as exc:
                raise argparse.ArgumentTypeError(
                    f"depths must be non-negative integers: {part!r}"
                ) from exc
            if depth not in seen:
                seen.add(depth)
                out.append(depth)
    if not out or any(depth < 0 for depth in out):
        raise argparse.ArgumentTypeError("depths must be non-negative integers")
    return out


def invoke(binary: Path, mode: str, loops: int, depth: int | None, groups: int | None = None) -> dict[str, tuple[int, int]]:
    # Keep benchmark processes independent of the caller's php.ini.
    args = [str(binary), "-n", "-d", "opcache.enable=0", "-d", "opcache.enable_cli=0",
            "-d", "opcache.jit=disable", "-d", "opcache.jit_buffer_size=0",
            "-d", "pcre.jit=0"]
    args += [str(SCRIPT), mode, str(loops)]
    if depth is not None:
        args.append(str(depth))
    if groups is not None:
        args.append(str(groups))
    proc = subprocess.run(args, text=True, capture_output=True, timeout=120)
    if proc.returncode or proc.stderr:
        raise RuntimeError(f"{binary} failed ({proc.returncode}): {proc.stderr.strip()}")
    rows: dict[str, tuple[int, int]] = {}
    import json
    for line in proc.stdout.splitlines():
        try:
            row = json.loads(line)
            name = row["check"]
            if name in rows:
                raise RuntimeError(f"{binary} emitted duplicate benchmark row: {name!r}")
            iterations = int(row["iterations"])
            if iterations != loops:
                raise RuntimeError(
                    f"{binary} emitted {name!r} with {iterations} iterations, expected {loops}"
                )
            rows[name] = (int(row["checksum"]), int(row["loop_ns"]))
        except (ValueError, KeyError, TypeError) as exc:
            raise RuntimeError(f"{binary} emitted invalid benchmark row: {line!r}") from exc
    if not rows:
        raise RuntimeError(f"{binary} emitted no benchmark rows")
    return rows


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("-r", type=int, default=5, help="timed repetitions")
    ap.add_argument("--loops", type=int, default=10_000)
    ap.add_argument("--calls-only", action="store_true",
                    help="isolate the call controls from property, literal and generator runs")
    ap.add_argument("--depths", nargs="+", default=["0,2,4,8"], help="generator depths (space or comma separated)")
    ap.add_argument("--generator-groups", type=int, default=8, help="yield groups per outer generator chain")
    ap.add_argument("--baseline", type=Path, help="older php-rs executable")
    ap.add_argument("--candidate", type=Path, default=Path(os.environ.get("PHP_RS", DEFAULT_RS)))
    ap.add_argument("--ref-php", type=Path, default=Path(os.environ.get("REF_PHP", DEFAULT_REF)))
    ap.add_argument("-n", action="store_true", help="accepted for compatibility")
    args = ap.parse_args()
    if args.r < 1 or args.loops < 1 or args.generator_groups < 1:
        ap.error("-r, --loops, and --generator-groups must be positive")
    try:
        depths = parse_depths(args.depths)
    except argparse.ArgumentTypeError as exc:
        ap.error(str(exc))
    binaries: list[tuple[str, Path]] = [("ref", args.ref_php)]
    if args.baseline:
        binaries.append(("baseline", args.baseline))
    binaries.append(("candidate", args.candidate))
    for label, binary in binaries:
        if not binary.is_file():
            ap.error(f"{label} executable not found: {binary}")

    # Keep every invocation's checksum anchored to the pinned reference.
    cases = [("calls", None), ("properties", None), ("literals", None)]
    cases += [("generators", depth) for depth in depths]
    cases += [("generator_batch", depth) for depth in depths]
    if args.calls_only:
        cases = [("calls", None)]
    samples: dict[tuple[str, int | None, str], list[float]] = {}
    for mode, depth in cases:
        # Run one untimed invocation per executable before collecting samples.
        warmed: dict[str, dict[str, tuple[int, int]]] = {}
        for label, binary in binaries:
            warmed[label] = invoke(binary, mode, args.loops, depth, args.generator_groups if mode == "generator_batch" else None)
        reference = warmed["ref"]
        for label, rows in warmed.items():
            if {k: v[0] for k, v in rows.items()} != {k: v[0] for k, v in reference.items()}:
                raise RuntimeError(f"{label} warmup checks differ for {mode}/{depth}")
        for iteration in range(args.r):
            # Rotate every executable, including the reference, to expose
            # order/thermal effects without changing the PHP workload.
            order = binaries[iteration % len(binaries):] + binaries[:iteration % len(binaries)]
            for label, binary in order:
                actual = invoke(binary, mode, args.loops, depth, args.generator_groups if mode == "generator_batch" else None)
                if actual.keys() != reference.keys():
                    raise RuntimeError(f"{label} checks differ for {mode}/{depth}")
                for name, (checksum, elapsed) in actual.items():
                    expected = reference[name][0]
                    if checksum != expected:
                        raise RuntimeError(f"{label} checksum mismatch {name}: {checksum} != {expected}")
                    samples.setdefault((name, depth, label), []).append(elapsed / args.loops)

    for key in sorted(samples, key=lambda item: (item[1] is not None, item[1] or -1, item[0], item[2])):
        name, depth, label = key
        vals = samples[key]
        median = statistics.median(vals)
        mad = statistics.median(abs(v - median) for v in vals)
        ref_vals = samples.get((name, depth, "ref"), [])
        ref_median = statistics.median(ref_vals) if ref_vals else 0.0
        relative = (median / ref_median - 1.0) if ref_median else 0.0
        print(f"{label:9} {name:28} depth={depth if depth is not None else '-':>3} "
              f"median={median:10.1f} ns/iter MAD={mad:8.1f} "
              f"relative(ref)={relative:+7.2%}")
        if "baseline" in {who for (_, _, who) in samples} and label == "candidate":
            base = samples.get((name, depth, "baseline"), [])
            if base:
                base_median = statistics.median(base)
                pair = median / base_median - 1.0 if base_median else 0.0
                print(f"{'':9} {name:28} depth={depth if depth is not None else '-':>3} "
                      f"candidate-vs-baseline={pair:+7.2%}")
    for label, _ in binaries[1:]:
        generator_names = sorted(
            {name for name, depth, who in samples if depth is not None and who == label}
        )
        for name in generator_names:
            points = []
            for depth in depths:
                values = samples.get((name, depth, label), [])
                if values:
                    points.append((depth, statistics.median(values)))
            if len(points) > 1:
                xbar = statistics.mean(x for x, _ in points)
                ybar = statistics.mean(y for _, y in points)
                slope = sum((x-xbar)*(y-ybar) for x,y in points) / sum((x-xbar)**2 for x,_ in points)
                print(f"{label:9} {name:28} depth slope={slope:+.1f} ns/depth")
    if args.baseline:
        for name in sorted({name for name, _, _ in samples}):
            points = []
            for depth in depths:
                candidate = samples.get((name, depth, "candidate"), [])
                baseline = samples.get((name, depth, "baseline"), [])
                if candidate and baseline:
                    points.append((depth, statistics.median(candidate) - statistics.median(baseline)))
            if len(points) > 1:
                xbar = statistics.mean(x for x, _ in points)
                ybar = statistics.mean(y for _, y in points)
                slope = sum((x-xbar)*(y-ybar) for x,y in points) / sum((x-xbar)**2 for x,_ in points)
                print(f"{'pair':9} {name:28} candidate-baseline depth slope={slope:+.1f} ns/depth")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (OSError, RuntimeError, subprocess.TimeoutExpired) as exc:
        print(f"interpreter_guards: error: {exc}", file=sys.stderr)
        raise SystemExit(1)
