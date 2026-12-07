#!/usr/bin/env python3
"""Measure definition lookup near the end of a large, unopened PHP file."""

import argparse
import asyncio
import json
import tempfile
import time
from pathlib import Path

from lsp import RequestError, benchmark_server, command_identity, elapsed, summary
from lsp_frameworks import location, locations_match, request


def fixtures(root, size):
    target = root / "Target.php"
    target_text = "<?php\nclass Target { static function make(): void {} }\n"
    target.write_text(target_text, encoding="utf-8")
    origin = root / "Large.php"
    source = "<?php\n" + "".join(f"function f{index}(){{Target::make();}}\n" for index in range(size))
    source += "function last(){Target::make();}\n"
    origin.write_text(source, encoding="utf-8")
    call = "function last(){Target::make();}"
    return [
        ("name_reference", request(origin, source, call, call.index("Target")),
         location(target, target_text, "class Target", "Target")),
        ("member_reference", request(origin, source, call, call.index("make")),
         location(target, target_text, "function make", "make")),
        ("declaration", request(origin, source, call, call.index("last")),
         location(origin, source, call, "last")),
    ]


def type_fixtures(root, size, dependent):
    target = root / "Target.php"
    target_text = r"""<?php
class Target { static function make(int $amount): self { return new self(); } }
function make_target(int $amount): Target { return new Target(); }
"""
    if dependent:
        target_text = """<?php
class Target {
    /** @template T
     * @param T $value
     * @return T
     */
    static function make($value) { return $value; }
}
class Alternate extends Target {}
/** @template T
 * @param T $value
 * @return T
 */
function make_target($value) { return $value; }
"""
    target.write_text(target_text, encoding="utf-8")
    functions = "".join(f"function f{index}(){{}}\n" for index in range(size))
    cases = {}
    for suffix in ("A", "B"):
        result_type = "Alternate" if dependent and suffix == "B" else "Target"
        expected = location(target, target_text, f"class {result_type}", result_type)
        argument = f"new \\{result_type}()" if dependent else "42"
        origin = root / f"Large{suffix}.php"
        source = f"<?php\nnamespace Bench{suffix};\n" + functions
        source += f"function last() {{ \\make_target({argument}); \\Target::make({argument}); }}\n"
        origin.write_text(source, encoding="utf-8")
        for label, needle, within in (
            ("function", r"\make_target(", 1),
            ("method", "::make(", 2),
        ):
            cases[label + "_" + suffix.lower()] = (request(origin, source, needle, within), expected)
    # Alternate closed files so an existing single-file snapshot cannot
    # conceal the cost of reconstructing ordinary argument calls.
    return [(name, params, expected) for name, (params, expected) in sorted(cases.items())]


async def measure(command, root, cases, method, queries, timeout):
    counts = {name: {"ms": [], "steady_ms": [], "misses": 0} for name, *_ in cases}
    options = {"maxFileSize": 16 * 1024 * 1024}
    async with benchmark_server(command, root, timeout, options=options) as (session, _, launched, _):
        await asyncio.wait_for(session.wait_index(), timeout)
        index_ms = (session.index_done_at - launched) * 1000
        for iteration in range(queries):
            for name, params, target in cases:
                count = counts[name]
                started = time.perf_counter()
                try:
                    result = await session.request(method, params)
                except RequestError as error:
                    count["misses"] += 1
                    count.setdefault("first_failure", {"code": error.code, "message": error.message})
                    continue
                latency = elapsed(started)
                if locations_match(result, [target], exact=True, single=True):
                    count["ms"].append(latency)
                    if iteration:
                        count["steady_ms"].append(latency)
                else:
                    count["misses"] += 1
                    count.setdefault("first_failure", result)
    return index_ms, session.peak_rss_mib, counts


async def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--command", required=True, action="append")
    parser.add_argument("--declarations", type=int, action="append", help="generated functions per file, repeatable")
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--queries", type=int, default=100)
    parser.add_argument("--timeout", type=float, default=45)
    parser.add_argument("--type-definition", action="store_true",
                        help="alternate type jumps on calls that take arguments in two closed files")
    parser.add_argument("--argument-dependent", action="store_true",
                        help="use generic contracts with a distinct result type in each closed file")
    parser.add_argument("--require-coverage", action="store_true")
    args = parser.parse_args()
    sizes = args.declarations or [1000, 20000]
    if min(*sizes, args.runs, args.queries) < 1 or args.timeout <= 0:
        parser.error("sizes, runs, queries and timeout must be positive")
    clean = True
    for size in sizes:
        with tempfile.TemporaryDirectory(prefix="php-analyzer-indexed-cursor-") as directory:
            root = Path(directory).resolve()
            type_definition = args.type_definition or args.argument_dependent
            cases = type_fixtures(root, size, args.argument_dependent) if type_definition else fixtures(root, size)
            method = "textDocument/typeDefinition" if type_definition else "textDocument/definition"
            rounds = [[] for _ in args.command]
            for run in range(args.runs):
                for step in range(len(args.command)):
                    index = (step + run) % len(args.command)
                    rounds[index].append(await measure(args.command[index], root, cases, method,
                                                       args.queries, args.timeout))
            for command, records in zip(args.command, rounds):
                probes = {}
                for name, *_ in cases:
                    samples = [counts[name] for _, _, counts in records]
                    misses = sum(sample["misses"] for sample in samples)
                    clean &= misses == 0
                    probes[name] = {
                        "round_trip_ms": summary([ms for sample in samples for ms in sample["ms"]]),
                        "steady_state_ms": summary([ms for sample in samples for ms in sample["steady_ms"]]),
                        "misses": misses,
                        "first_failure": next((sample["first_failure"] for sample in samples if sample["misses"]), None),
                    }
                memory = [rss for _, rss, _ in records]
                print(json.dumps({
                    "command": command,
                    "identity": command_identity(command, None),
                    "generated_functions": size,
                    "method": method,
                    "argument_dependent": args.argument_dependent,
                    "index_done_ms": summary([ms for ms, _, _ in records]),
                    "peak_rss_mib": {**summary(memory), "max": round(max(memory), 3)},
                    "probes": probes,
                }), flush=True)
    return int(args.require_coverage and not clean)


if __name__ == "__main__":
    raise SystemExit(asyncio.run(main()))
