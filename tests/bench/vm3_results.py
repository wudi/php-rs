#!/usr/bin/env python3
"""Audit a VM3 release comparison directory and report the original 5× gate."""
import argparse
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from framework_pairs import ARMS, summarize

# Each edge must use the same executable wherever an endpoint is reused.
EDGES = {
    "vm3a": ("none", "frame"),
    "vm3b": ("plain", "scalar"),
    "vm3c": ("frame", "plain"),
    "combined": ("none", "scalar"),
    "global": ("original", "scalar"),
}
ORIGINAL = "fbcd8aeae7b7f1d98c97505f73e1c65558b50f527eea54238949be6d76e05498"


def audit(directory):
    fingerprints = {"original": ORIGINAL}
    inputs = {}
    results = {}
    for edge, pair in EDGES.items():
        for phase in ("cold", "warm", "repeat"):
            name = f"{edge}-{phase}"
            data = json.loads((directory / f"{name}.json").read_text())
            row = summarize(data, strict=True)
            if row["warm"] != (phase != "cold") or row["rounds"] != 9:
                raise ValueError(f"{name}: expected one warmup and nine trials in the specified mode")
            for label, build in zip(ARMS, ("php", *pair), strict=True):
                digest = row["binaries_sha256"][label]
                if fingerprints.setdefault(build, digest) != digest:
                    raise ValueError(f"{name}: inconsistent {build} fingerprint")
            for program, workload in data["workloads"].items():
                identity = (data["corpora"], workload["commands"]["php"][1:],
                            json.dumps(workload["runs"]["php"][0]["check"]))
                if inputs.setdefault(program, identity) != identity:
                    raise ValueError(f"{name}: {program} flags, script, corpus or result changed")
            results[name] = row
    if len(set(fingerprints.values())) != len(fingerprints):
        raise ValueError("two different build labels identify the same executable")
    # Keep every program equally weighted. Do not add isolated deltas.
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    try:
        results = audit(args.directory)
    except (OSError, ValueError, KeyError, IndexError, TypeError) as error:
        parser.error(str(error))
    for name, row in results.items():
        print(f"{name:17} loop={row['time_ratio'] - 1:+.3%} "
              f"wall={row['wall_ratio'] - 1:+.3%} RSS={row['rss_ratio'] - 1:+.3%}")
    ratios = [results[f"global-{phase}"]["time_ratio"] for phase in ("cold", "warm", "repeat")]
    print("Original time retained (cold, warm, repeat)", *(f"{r:.3%}" for r in ratios))
    passed = max(ratios) <= 0.20
    print("5× timing gate", "PASS" if passed else "FAIL")
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
