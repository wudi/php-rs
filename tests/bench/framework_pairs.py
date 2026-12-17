#!/usr/bin/env python3
"""Recompute paired interpreter results from frameworks.py --trials files.

Each input must contain its own baseline, candidate and PHP measurements.
Never compare candidates with a baseline sampled in a different invocation.
Use --strict for three-arm --interpreter-only --baseline trials.
"""
import argparse
import json
import math
from pathlib import Path
from statistics import geometric_mean, median

ARMS = ("php", "baseline", "php-rs")
WORKLOADS = {p.stem for p in Path(__file__).with_name("frameworks").glob("*.php")}


def summarize(data, *, strict=False):
    workloads = data["workloads"]
    if set(workloads) != WORKLOADS:
        raise ValueError(f"unexpected workload set: {set(workloads) ^ WORKLOADS}")
    if strict:
        for arm in ARMS:
            digest = data["binaries_sha256"][arm]
            if len(digest) != 64 or any(c not in "0123456789abcdef" for c in digest):
                raise ValueError(f"{arm}: invalid executable fingerprint")
    rounds = None
    binaries = None
    rows = {}
    for name, workload in workloads.items():
        commands = workload["commands"]
        runs = workload["runs"]
        if strict and (set(commands) != set(ARMS) or set(runs) != set(ARMS)):
            raise ValueError(f"{name}: expected only PHP, baseline and candidate")
        programs = tuple(commands[arm][0] for arm in ARMS)
        if binaries is None:
            binaries = programs
        if programs != binaries or any(commands[arm][1:] != commands["php"][1:] for arm in ARMS):
            raise ValueError(f"{name}: mismatched executables or arguments")
        if strict and Path(commands["php"][-1]).parts[-4:] != ("tests", "bench", "frameworks", name + ".php"):
            raise ValueError(f"{name}: expected the standard script and iteration count")
        expected = json.dumps(runs["php"][0]["check"])
        metrics = {}
        for index, arm in enumerate(ARMS):
            samples = runs[arm]
            if rounds is None:
                rounds = len(samples) - 1
            if rounds < 1 or len(samples) != rounds + 1:
                raise ValueError(f"{name}/{arm}: unmatched trial count")
            if strict and rounds % len(ARMS):
                raise ValueError(f"{name}/{arm}: incomplete rotation")
            for i, sample in enumerate(samples):
                passes = sample["passes_ms"]
                if strict and (sample["position"] != (index - i) % len(ARMS)
                               or sample["exit_status"] != 0 or sample["stderr"] != ""):
                    raise ValueError(f"{name}/{arm}/{i}: unexpected launch order or diagnostics")
                if sample.get("exit_status", 0) != 0 or sample.get("stderr", ""):
                    raise ValueError(f"{name}/{arm}/{i}: child failed or produced diagnostics")
                if sample["warmup"] != (i == 0) or json.dumps(sample["check"]) != expected:
                    raise ValueError(f"{name}/{arm}/{i}: warmup or checksum mismatch")
                if len(passes) != (2 if data["warm"] else 1) or passes[-1] != sample["ms"]:
                    raise ValueError(f"{name}/{arm}/{i}: unexpected timing pass")
                if not all(math.isfinite(x) and x > 0 for x in
                           [*passes, sample["wall_ms"], sample["peak_rss_bytes"]]):
                    raise ValueError(f"{name}/{arm}/{i}: invalid measurement")
            measured = samples[1:]
            metrics[arm] = {k: median(r[k] for r in measured)
                            for k in ("ms", "wall_ms", "peak_rss_bytes")}
            metrics[arm]["mad_ms"] = median(abs(r["ms"] - metrics[arm]["ms"]) for r in measured)
        rows[name] = metrics

    def ratios(key, denominator="baseline"):
        return [row["php-rs"][key] / row[denominator][key] for row in rows.values()]

    return {"warm": data["warm"], "rounds": rounds, "executables": dict(zip(ARMS, binaries)),
            "binaries_sha256": data.get("binaries_sha256"),
            "time_ratio": geometric_mean(ratios("ms")), "php_ratio": geometric_mean(ratios("ms", "php")),
            "wall_ratio": median(ratios("wall_ms")), "rss_ratio": median(ratios("peak_rss_bytes")),
            "workloads": rows}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trials", type=Path, nargs="+")
    parser.add_argument("--json", action="store_true", help="include each workload median and MAD")
    parser.add_argument("--strict", action="store_true",
                        help="require binary hashes, balanced rotation, default loops, status and stderr")
    args = parser.parse_args()
    results = {}
    for path in args.trials:
        try:
            result = summarize(json.loads(path.read_text()), strict=args.strict)
        except (ValueError, KeyError, IndexError, TypeError) as error:
            parser.error(f"{path}: {error}")
        if args.json:
            results[str(path)] = result
        else:
            print(f"{path.name} rounds={result['rounds']} PHP={result['php_ratio']:.3f}x "
                  f"time={result['time_ratio'] - 1:+.3%} wall={result['wall_ratio'] - 1:+.3%} "
                  f"RSS={result['rss_ratio'] - 1:+.3%}")
    if args.json:
        print(json.dumps(results, indent=2))


if __name__ == "__main__":
    main()
