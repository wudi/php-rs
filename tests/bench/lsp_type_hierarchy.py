#!/usr/bin/env python3
"""Measure exact type and call hierarchy results for closed files."""

import argparse
import asyncio
import json
import re
import tempfile
import time
from pathlib import Path

from lsp import RequestError, benchmark_server, command_identity, elapsed, summary
from lsp_frameworks import location, position_at, request


def make_workspace(root, files, functions):
    unrelated = root / "unrelated"
    unrelated.mkdir()
    for ordinal in range(files):
        (unrelated / f"{ordinal}.php").write_text(f"<?php class Unrelated{ordinal} {{}}\n")

    def declaration(path, text, name):
        uri, start, end = location(path, text, f"class {name}", name)
        return {
            "name": name, "kind": 5, "uri": uri,
            "range": {"start": position_at(text, text.index(f"class {name}")),
                      "end": position_at(text, text.index("}", text.index(f"class {name}")) + 1)},
            "selectionRange": {"start": start, "end": end},
        }

    source = "<?php\n" + "".join(f"function helper{i}() {{}}\n" for i in range(functions))
    source += "/* 🧪 */ class Base {\n}\n"
    parent = root / "Base.php"
    parent.write_text(source)
    base = declaration(parent, source, "Base")
    child = root / "Child.php"
    child_source = "<?php\nclass First extends Base {\n}\nclass Second extends Base {\n}\n"
    child.write_text(child_source)
    children = [declaration(child, child_source, name) for name in ("First", "Second")]
    return [
        ("prepare", "textDocument/prepareTypeHierarchy",
         request(parent, source, "class Base", len("class ")), [base]),
        ("subtypes", "typeHierarchy/subtypes", {"item": {**base, "data": {"fqn": "Base"}}}, children),
        ("supertypes", "typeHierarchy/supertypes",
         {"item": {**children[0], "data": {"fqn": "First"}}}, [base]),
    ]


def make_call_workspace(root, functions, sites):
    def item(path, text, name):
        needle = f"function {name}"
        uri, start, end = location(path, text, needle, name)
        body_start = text.index(needle)
        return {
            "name": name, "kind": 12, "uri": uri,
            "range": {"start": position_at(text, body_start),
                      "end": position_at(text, text.index("}", body_start) + 1)},
            "selectionRange": {"start": start, "end": end},
        }

    target = root / "Target.php"
    target_source = "<?php\nfunction target() {}\n"
    target.write_text(target_source)
    destination = item(target, target_source, "target")
    origin = root / "Origin.php"
    source = "<?php\n" + "".join(f"function helper{i}() {{}}\n" for i in range(functions))
    source += "function invoke() {\n" + "    /* 🧪 */ target();\n" * sites + "}\n"
    origin.write_text(source)
    caller = item(origin, source, "invoke")
    ranges = [{"start": position_at(source, match.start()), "end": position_at(source, match.end())}
              for match in re.finditer(r"target(?=\(\))", source)]
    return [
        ("prepare", "textDocument/prepareCallHierarchy",
         request(origin, source, "function invoke", len("function ")), [caller]),
        ("outgoing", "callHierarchy/outgoingCalls", {"item": {**caller, "data": {
            "fqn": "invoke", "name": "invoke",
        }}}, [{"to": destination, "fromRanges": ranges}]),
        ("incoming", "callHierarchy/incomingCalls", {"item": {**destination, "data": {
            "fqn": "target", "name": "target",
        }}}, [{"from": caller, "fromRanges": ranges}]),
    ]


def exact_result(result, expected):
    if not isinstance(result, list) or len(result) != len(expected):
        return False
    if "name" in expected[0]:
        result = sorted(result, key=lambda item: item["name"])
    def project(item, template):
        return {key: project(item[key], expected) if isinstance(expected, dict) else item[key]
                for key, expected in template.items()}
    try:
        return [project(item, template) for item, template in zip(result, expected)] == expected
    except (KeyError, TypeError):
        return False


async def measure(command, root, probes, queries, timeout, calls):
    measurements = {name: {"ms": [], "misses": 0} for name, *_ in probes}
    capability = "callHierarchy" if calls else "typeHierarchy"
    async with benchmark_server(command, root, timeout,
                                capabilities={"textDocument": {capability: {}}}) as (session, info, launched, _):
        await asyncio.wait_for(session.wait_index(), timeout)
        index_done_ms = (session.index_done_at - launched) * 1000
        if not info["capabilities"].get(capability + "Provider"):
            for result in measurements.values():
                result.update(misses=queries, first_failure=capability + " not advertised")
        else:
            for _ in range(queries):
                for name, method, params, expected in probes:
                    entry = measurements[name]
                    started = time.perf_counter()
                    try:
                        result = await session.request(method, params)
                    except RequestError as error:
                        result = {"code": error.code, "message": error.message}
                    latency = elapsed(started)
                    if exact_result(result, expected):
                        entry["ms"].append(latency)
                    else:
                        entry["misses"] += 1
                        entry.setdefault("first_failure", result)
    return measurements, index_done_ms, session.peak_rss_mib


async def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--command", action="append", required=True)
    parser.add_argument("--files", type=int, default=12000)
    parser.add_argument("--functions", type=int, default=5000)
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--queries", type=int, default=80)
    parser.add_argument("--timeout", type=float, default=45)
    parser.add_argument("--require-coverage", action="store_true")
    parser.add_argument("--calls", type=int, help="measure call hierarchy with this many repeated call sites")
    args = parser.parse_args()
    if min(args.files, args.functions) < 0 or min(args.runs, args.queries, args.timeout) <= 0 or args.calls == 0 or (args.calls or 0) < 0:
        parser.error("file and function counts must be nonnegative and runs, queries and timeout positive")
    clean = True
    with tempfile.TemporaryDirectory(prefix="lsp-type-hierarchy-") as directory:
        root = Path(directory).resolve()
        probes = make_call_workspace(root, args.functions, args.calls) if args.calls else make_workspace(root, args.files, args.functions)
        samples = [[] for _ in args.command]
        for run in range(args.runs):
            for offset in range(len(args.command)):
                index = (run + offset) % len(args.command)
                samples[index].append(await measure(args.command[index], root, probes, args.queries, args.timeout, bool(args.calls)))
        for command, runs in zip(args.command, samples):
            results = {}
            for name, *_ in probes:
                reports = [metrics[name] for metrics, _, _ in runs]
                misses = sum(report["misses"] for report in reports)
                clean &= misses == 0
                results[name] = {
                    "ms": summary([ms for report in reports for ms in report["ms"]]),
                    "misses": misses,
                    "first_failure": next((report.get("first_failure") for report in reports if report["misses"]), None),
                }
            index_times = [ms for _, ms, _ in runs]
            rss = [mib for _, _, mib in runs]
            print(json.dumps({"command": command, "identity": command_identity(command, None),
                              "unrelated_files": 0 if args.calls else args.files, "preceding_functions": args.functions,
                              "call_sites": args.calls,
                              "index_done_ms": summary(index_times),
                              "peak_rss_mib": {**summary(rss), "max": round(max(rss), 3)},
                              "probes": results}), flush=True)
    return int(args.require_coverage and not clean)


if __name__ == "__main__":
    raise SystemExit(asyncio.run(main()))
