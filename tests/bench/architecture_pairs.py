#!/usr/bin/env python3
"""Compare one isolated pair with PHP, rotating process order and checking every result."""
import argparse
import hashlib
import itertools
import json
import math
from pathlib import Path
from statistics import median
import subprocess

HERE = Path(__file__).resolve().parent
PROBES = {
    "append": ("string_append.php", ["literal", "local", "property", "byte", "slice", "shared",
                                     "reference", "number"]),
    "fresh": ("fresh_reference_sends.php", ["local", "static", "method", "nested", "same",
                                           "alias", "control"]),
    "reserved": ("reserved_send.php", ["computed", "lookup", "adjacent", "reference"]),
    "optional": ("optional_reference.php", ["global", "static", "pending", "method", "regex",
                                          "reference", "plain"]),
    "parameters": ("builtin_parameters.php", ["defaults", "supplied", "alternating", "regex",
                                                "varying", "reference", "coerce", "override"]),
    "substrings": ("substring_count.php", ["single", "dense", "gapped", "sparse", "missing", "prefix"]),
    "inputs": ("builtin_inputs.php", ["default", "null", "cast", "format", "integer", "coerce", "plain"]),
    "truth": ("borrowed_truth.php", ["integer", "boolean", "string", "choose", "temporary", "nullish"]),
    "compare": ("string_comparisons.php", ["label", "numeric", "query", "order", "both", "integer"]),
    "stream": ("foreach_echo.php", ["direct", "nested", "array", "count"]),
    "sends": ("nested_sends.php", ["call", "array", "constant", "nested", "control"]),
    "prefix": ("call_prefix.php", ["function", "method", "static", "dynamic", "path", "offset", "control"]),
    "refcall": ("reference_frames.php", ["function", "static", "method", "value", "plain", "fresh"]),
    "receive": ("receive_arguments.php", ["missing", "array", "integer", "coerce", "supplied",
                                         "deferred", "literal"]),
    "relative": ("relative_static_calls.php", ["self", "late", "pending", "named", "inherited"]),
    "receivers": ("receiver_calls.php", ["property", "chain", "nested", "mixed", "array", "local"]),
    "fluent": ("static_returns.php", ["chain", "peer", "nullable", "framed", "subclass", "control"]),
    "listeners": ("listener_calls.php", ["extra", "exact", "mixed"]),
    "pending": ("pending_frames.php", ["method", "function", "nested", "adjacent", "dynamic",
                                       "implicit", "alias"]),
    "filterrows": ("filter_rows.php", ["field", "both", "either", "mixed", "typed", "key", "plain"],
                   ["packed", "keyed"]),
    "splitfirst": ("url_decode.php", ["first", "query", "formquery", "other"],
                   ["plain", "escaped", "plus"]),
    "urldecode": ("url_decode.php", ["raw", "form", "wrapper", "query"],
                  ["plain", "escaped", "plus"]),
    "guardfetch": ("guarded_fetch.php", ["wrapped", "direct", "chain", "isset", "literal",
                                        "different"], ["id", "missing"]),
    "guarded": ("guarded_array_calls.php", ["accept", "contains", "both", "object", "direct"],
                ["id", "missing"]),
    "iterators": ("iterator_steps.php", ["dense", "keyed", "sparse", "strings", "view", "array"],
                  ["64", "4096"]),
    "rowcolumns": ("row_columns.php", ["literal", "variable", "numeric", "repeat", "periodic"],
                   ["256", "4096"]),
    "packedrows": ("packed_rows.php", ["packed", "last", "periodic", "mixed"], ["256", "4096"]),
    "dimensions": ("dimension_consumers.php", ["add", "assign", "hit", "miss"], ["packed", "hash"]),
    "stringkeys": ("string_key_lookup.php", ["shared", "equal", "miss", "fresh"],
                   ["3", "4", "6", "8", "9", "16", "64"]),
    "keytemps": ("temporary_key_operands.php", ["local", "assign", "property", "both", "fresh"],
                 ["key", "1", "missing"]),
    "boundaries": ("delegated_call_boundaries.php", ["call", "offset", "plain"], ["0", "1", "5", "64"]),
    "predicate": ("array_predicate_edges.php", ["static", "function", "direct"], ["key", "missing"]),
    "consumers": ("key_consumers.php", ["assign", "branch", "negative", "first", "literal",
                                       "reference", "scalar"], ["key", "1", "missing"]),
    "nested": ("nested_append.php", ["local", "declared", "index", "variable", "string",
                                     "row", "shared", "temporary"], ["512", "8192"]),
    "rows": ("declared_rows.php", ["scalar", "explicit", "implicit", "method", "temporary"],
             ["512", "8192"]),
    "forward": ("argument_forward.php", ["exact", "static", "weak", "widen", "reference", "body"]),
    "conversions": ("return_conversions.php", ["receive", "union", "preserve", "weakReturn",
                                                "nullable", "decimal", "two", "staticReceive",
                                                "staticReturn"]),
    "local": ("local_return.php", ["array", "checked", "fresh", "alias", "string", "scalar"]),
    "closure": ("literal_calls.php", ["plain", "named", "typed", "local", "typedLocal",
                                     "typedStatic", "temp", "closure", "static"]),
}


def measure(binaries, script, args, reps):
    samples = {name: [] for name in binaries}
    names = list(binaries)
    checksum = None
    for i in range(reps + 1):
        offset = i % len(names)
        order = names[offset:] + names[:offset]
        if i % 2:
            order.reverse()
        for name in order:
            command = [binaries[name], "-n", script, *args]
            proc = subprocess.run(command, text=True, capture_output=True, timeout=40, check=True)
            if proc.stderr or len(proc.stdout.splitlines()) != 1:
                raise ValueError(f"{command} unexpected output {proc.stdout!r} {proc.stderr!r}")
            result, elapsed = proc.stdout.strip().rsplit(" ", 1)
            ns = float(elapsed)
            if checksum is None:
                checksum = result
            if not result or result != checksum or not math.isfinite(ns) or ns <= 0:
                raise ValueError(f"{command} expected {checksum!r}, got {proc.stdout!r}")
            if i:
                samples[name].append(ns)
    med = {name: median(values) for name, values in samples.items()}
    mad = {name: median(abs(x - med[name]) for x in values) for name, values in samples.items()}
    return {"checksum": checksum, "medians": med, "mad": mad, "raw": samples}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("group", choices=PROBES)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("--reference", type=Path,
                        default=HERE.parents[1] / "target/php-reference-8.5.14-dev/sapi/cli/php")
    parser.add_argument("--reps", type=int, default=15)
    parser.add_argument("--json", type=Path)
    args = parser.parse_args()
    if args.reps < 1:
        parser.error("--reps must be positive")
    bins = {key: getattr(args, key).resolve() for key in ("baseline", "candidate", "reference")}
    digests = {k: hashlib.sha256(path.read_bytes()).hexdigest() for k, path in bins.items()}
    if len(set(digests.values())) != len(bins):
        parser.error("supply three distinct binaries")
    script, *axes = PROBES[args.group]
    cases = {}
    for values in itertools.product(*axes):
        label = " ".join([script, *values])
        row = measure(bins, HERE / script, values, args.reps)
        cases[label] = row
        med = row["medians"]
        delta = med["candidate"] / med["baseline"] - 1
        print(label, *(f"{k} {v:.3f} ±{row['mad'][k]:.3f}" for k, v in med.items()),
              f"{delta:+.2%}", flush=True)
    if args.json:
        args.json.write_text(json.dumps({"binaries": digests, "cases": cases}, indent=2) + "\n")


if __name__ == "__main__":
    main()
