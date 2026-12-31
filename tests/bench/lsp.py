#!/usr/bin/env python3
"""Compare stdio LSP indexing, definition latency, and peak RSS."""
import argparse
import asyncio
import hashlib
import json
import math
import os
import platform
import re
import shlex
import shutil
import signal
import statistics
import subprocess
import sys
import tempfile
import time
from contextlib import ExitStack, asynccontextmanager, nullcontext
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from rust_fixtures import exported
from lsp_frameworks import installed_packages, locations_match, position_at

ROOT = Path(__file__).resolve().parents[2]
DEFAULT_COMMAND = shlex.join([str(ROOT / "target/release/php-analyzer"), "--stdio"])

CORPORA = {
    "codeigniter": ("system", "CodeIgniter", [
        ("HTTP/Response.php", "HTTP\\Response"),
        ("Router/RouteCollection.php", "Router\\RouteCollection"),
        ("Database/BaseBuilder.php", "Database\\BaseBuilder"),
    ]),
    "drupal": ("core/lib/Drupal", "Drupal", [
        ("Core/Url.php", "Core\\Url"),
        ("Core/Field/BaseFieldDefinition.php", "Core\\Field\\BaseFieldDefinition"),
        ("Component/Utility/NestedArray.php", "Component\\Utility\\NestedArray"),
    ]),
    "laravel": ("src/Illuminate", "Illuminate", [
        ("Collections/Collection.php", "Support\\Collection"),
        ("Routing/Router.php", "Routing\\Router"),
        ("Foundation/Application.php", "Foundation\\Application"),
        ("Container/Container.php", "Container\\Container"),
        ("Http/Request.php", "Http\\Request"),
    ]),
    "symfony": ("src/Symfony/Component", "Symfony\\Component", [
        ("HttpFoundation/Request.php", "HttpFoundation\\Request"),
        ("Routing/Router.php", "Routing\\Router"),
        ("DependencyInjection/Container.php", "DependencyInjection\\Container"),
        ("Console/Application.php", "Console\\Application"),
        ("EventDispatcher/EventDispatcher.php", "EventDispatcher\\EventDispatcher"),
    ]),
    "wordpress": ("wp-includes", "", [
        (f"class-{name.lower().replace('_', '-')}.php", name)
        for name in ("WP", "WP_Query", "WP_Error", "WP_Hook", "WP_User")
    ]),
}


CALL_PROBES = {
    "codeigniter": [
        ("CodeIgniter\\HTTP\\Response", "setStatusCode", "system/HTTP/ResponseTrait.php"),
        ("CodeIgniter\\Model", "findAll", "system/BaseModel.php"),
        (None, "response", "system/Common.php"),
    ],
    "drupal": [
        ("Drupal\\Core\\Url", "getRouteName", "core/lib/Drupal/Core/Url.php"),
        ("Drupal\\Core\\Field\\BaseFieldDefinition", "setDefaultValue",
         "core/lib/Drupal/Core/Field/BaseFieldDefinition.php"),
        (None, "drupal_install_profile_distribution_name", "core/includes/install.inc"),
    ],
    "laravel": [
        ("Illuminate\\Support\\Collection", "map", "src/Illuminate/Collections/Collection.php"),
        ("Illuminate\\Database\\Eloquent\\Collection", "first", "src/Illuminate/Collections/Collection.php"),
        ("Illuminate\\Foundation\\Application", "bind", "src/Illuminate/Container/Container.php"),
    ],
    "symfony": [
        ("Symfony\\Component\\HttpFoundation\\Request", "getMethod", "src/Symfony/Component/HttpFoundation/Request.php"),
        ("Symfony\\Component\\HttpFoundation\\JsonResponse", "getStatusCode", "src/Symfony/Component/HttpFoundation/Response.php"),
        ("Symfony\\Component\\HttpFoundation\\JsonResponse", "setStatusCode", "src/Symfony/Component/HttpFoundation/Response.php"),
    ],
    "wordpress": [
        ("WP_Query", "parse_query", "wp-includes/class-wp-query.php"),
        ("WP_Error", "get_error_message", "wp-includes/class-wp-error.php"),
        (None, "add_action", "wp-includes/plugin.php"),
    ],
}


CHAIN_PROBES = {
    "codeigniter": [
        (
            r"function build(\CodeIgniter\Database\BaseConnection $db) { $db->table('users')->where('active', 1)->orderBy('name'); }",
            "orderBy", "system/Database/BaseBuilder.php",
        ),
    ],
    "drupal": [
        (
            r"\Drupal\Core\Url::fromRoute('system.admin')->getRouteName();",
            "getRouteName", "core/lib/Drupal/Core/Url.php",
        ),
    ],
    "laravel": [
        (
            r"\Illuminate\Support\Facades\Route::get('/probe')->name('probe');",
            "name", "src/Illuminate/Routing/Route.php",
        ),
        (
            r"function probe(\Illuminate\Support\Collection $items) { $items->filter()->map(fn ($item) => (string) $item)->first(); }",
            "first", "src/Illuminate/Collections/Collection.php",
        ),
    ],
    "symfony": [
        (
            r"function response(\Symfony\Component\HttpFoundation\Response $response) { $response->setContent('ok')->setStatusCode(201)->getContent(); }",
            "getContent", "src/Symfony/Component/HttpFoundation/Response.php",
        ),
        (
            r"function request(\Symfony\Component\HttpFoundation\Request $request) { $request->duplicate()->getMethod(); }",
            "getMethod", "src/Symfony/Component/HttpFoundation/Request.php",
        ),
    ],
    "wordpress": [
        (
            r"\WP_HTML_Processor::create_fragment('<a>')?->get_tag();",
            "get_tag", "wp-includes/html-api/class-wp-html-processor.php",
        ),
    ],
}


def corpus_input(root, kind, workload="classes"):
    if kind is None:
        path = root / "index.php"
        text = path.read_text()
        offset = text.index("new UserController") + len("new ")
        line = text.count("\n", 0, offset)
        column = offset - text.rfind("\n", 0, offset) - 1
        return path, text, [(line, column, root / "src/Controller/UserController.php")]
    if workload == "chains":
        lines = ["<?php"]
        probes = []
        for expression, method, path in CHAIN_PROBES[kind]:
            probes.append((len(lines), expression.rindex("->" + method) + 2, root / path))
            lines.append(expression)
        return root / "__lsp_bench_chains__.php", "\n".join(lines) + "\n", probes
    if workload == "calls":
        lines = ["<?php"]
        probes = []
        for index, (owner, name, path) in enumerate(CALL_PROBES[kind]):
            if owner:
                lines.append(f"function probe{index}(\\{owner} $receiver) {{")
                prefix = "    $receiver->"
            else:
                prefix = "\\"
            probes.append((len(lines), len(prefix), root / path))
            lines.append(f"{prefix}{name}();")
            if owner:
                lines.append("}")
        return root / "__lsp_bench_calls__.php", "\n".join(lines) + "\n", probes
    directory, namespace, symbols = CORPORA[kind]
    prefix = f"\\{namespace}\\" if namespace else "\\"
    text = "<?php\n" + "".join(f"new {prefix}{name}();\n" for _, name in symbols)
    return root / "__lsp_bench_probe__.php", text, [
        (line, 4, root / directory / path)
        for line, (path, _) in enumerate(symbols, 1)
    ]


def timed_command(command):
    if sys.platform == "darwin":
        return ["/usr/bin/time", "-l", *shlex.split(command)]
    return ["/usr/bin/time", "-f", "peak_rss_kib=%M", *shlex.split(command)]


def peak_rss(stderr):
    match = re.search(rb"^\s*(\d+)\s+maximum resident set size$", stderr, re.M)
    if match:
        return int(match[1]) / 1024**2
    match = re.search(rb"^peak_rss_kib=(\d+)$", stderr, re.M)
    if match:
        return int(match[1]) / 1024
    raise RuntimeError("Missing peak RSS from /usr/bin/time")


class RequestError(RuntimeError):
    def __init__(self, method, error):
        self.code = error.get("code")
        self.message = error.get("message")
        super().__init__(f"{method}: {error}")


class Session:
    def __init__(self, process, timeout):
        self.process = process
        self.timeout = timeout
        self.request_id = 0
        self.index_done_at = None
        self.index_announced_at = None
        self.index_counts = None
        self.cached_files = None
        self.queued = None
        self.startup_ms = {}

    async def send(self, message):
        payload = json.dumps({"jsonrpc": "2.0", **message}).encode()
        self.process.stdin.write(f"Content-Length: {len(payload)}\r\n\r\n".encode() + payload)
        await asyncio.wait_for(self.process.stdin.drain(), self.timeout)

    async def notify(self, method, params=None):
        await self.send({"method": method, "params": params})

    async def receive(self):
        headers = await self.process.stdout.readuntil(b"\r\n\r\n")
        fields = dict(line.split(b":", 1) for line in headers.strip().lower().splitlines())
        return json.loads(await self.process.stdout.readexactly(int(fields[b"content-length"])))

    async def request(self, method, params=None):
        self.request_id += 1
        request_id = self.request_id
        try:
            return await asyncio.wait_for(self.exchange(request_id, method, params), self.timeout)
        except asyncio.TimeoutError as error:
            raise RuntimeError(f"{method} timed out after {self.timeout:g} s") from error

    async def handle(self, reply):
        if "method" in reply and "id" in reply:
            if reply["method"] == "workspace/configuration":
                response = {"result": [None] * len(reply["params"]["items"])}
            elif reply["method"] in ("client/registerCapability", "client/unregisterCapability") and all(
                registration["method"] == "workspace/didChangeWatchedFiles"
                for registration in reply["params"].get("registrations", reply["params"].get("unregisterations", []))
            ):
                response = {"result": None}
            else:
                response = {"error": {"code": -32601, "message": "Unsupported client request"}}
            await self.send({"id": reply["id"], **response})
        elif reply.get("method") == "indexingEnded":
            self.index_done_at = time.perf_counter()
            params = reply.get("params") or {}
            if "indexedCount" in params:
                self.index_counts = {key: params[key] for key in ("indexedCount", "queuedCount") if key in params}
        elif reply.get("method") == "window/logMessage":
            message = reply["params"]["message"]
            if match := re.search(r"Indexer: Indexing finished\. (\d+) of (\d+) files indexed", message):
                self.index_counts = {"indexedCount": int(match[1]), "queuedCount": int(match[2])}
            if match := re.fullmatch(r"php-analyzer: indexing (\d+) files", message):
                self.queued = int(match[1])
                self.index_announced_at = time.perf_counter()
            if match := re.fullmatch(r"php-analyzer: reused (\d+) cached files", message):
                self.cached_files = int(match[1])
            if match := re.fullmatch(r"php-analyzer: indexing complete(?: \((\d+) files indexed\))?", message):
                self.index_done_at = time.perf_counter()
                self.index_counts = {"queuedCount": self.queued, "indexedCount": int(match[1]) if match[1] else None}
                if self.cached_files is not None:
                    self.index_counts["cachedFiles"] = self.cached_files

    async def wait_index(self):
        while self.index_done_at is None:
            await self.handle(await self.receive())

    async def exchange(self, request_id, method, params):
        await self.send({"id": request_id, "method": method, "params": params})
        while True:
            reply = await self.receive()
            if "method" not in reply and reply.get("id") == request_id:
                if "error" in reply:
                    raise RequestError(method, reply["error"])
                return reply["result"]
            await self.handle(reply)


def elapsed(start):
    return (time.perf_counter() - start) * 1000


@asynccontextmanager
async def benchmark_server(command, root, timeout, options=None, capabilities=None, storage=None):
    cache_directory = tempfile.TemporaryDirectory(prefix="lsp-bench-") if storage is None else nullcontext(storage)
    with cache_directory as cache, tempfile.TemporaryFile() as log:
        launched = time.perf_counter()
        process = await asyncio.create_subprocess_exec(
            *timed_command(command), stdin=asyncio.subprocess.PIPE,
            start_new_session=True,
            stdout=asyncio.subprocess.PIPE, stderr=log,
        )
        session = Session(process, timeout)
        session.startup_ms["subprocess_created_ms"] = elapsed(launched)
        try:
            initialize_started = time.perf_counter()
            info = await session.request("initialize", {
                "processId": None, "rootUri": root.as_uri(),
                "workspaceFolders": [{"uri": root.as_uri(), "name": root.name}],
                "capabilities": capabilities or {},
                "initializationOptions": {"storagePath": cache, "globalStoragePath": cache, **(options or {})},
            })
            initialized_at = time.perf_counter()
            initialize = (initialized_at - launched) * 1000
            session.startup_ms["initialize_ms"] = initialize
            session.startup_ms["initialize_round_trip_ms"] = (initialized_at - initialize_started) * 1000
            await session.notify("initialized", {})
            yield session, info, launched, initialize
            await session.request("shutdown")
            await session.notify("exit")
            if await asyncio.wait_for(process.wait(), timeout):
                raise RuntimeError(f"Server exited with status {process.returncode}")
            log.seek(0)
            session.peak_rss_mib = peak_rss(log.read())
        except (RuntimeError, OSError, asyncio.TimeoutError, EOFError) as error:
            log.seek(0, 2)
            log.seek(max(0, log.tell() - 4000))
            stderr = log.read().decode(errors="replace").strip()
            raise RuntimeError(f"{command}: {error}\n{stderr}".rstrip()) from error
        finally:
            if process.returncode is None:
                try:
                    os.killpg(process.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                await process.wait()


async def run(command, root, workload, timeout, queries, target_check="file", all_startup_probes=False):
    path, text, probes = workload
    document = {"uri": path.as_uri()}
    cases = [
        ({"textDocument": document, "position": {"line": line, "character": column}},
         target.as_uri(), declaration_span(text, line, column, target) if target_check != "file" else None)
        for line, column, target in probes
    ]

    async with benchmark_server(command, root, timeout) as (session, info, launched, initialize):
        if not info["capabilities"].get("definitionProvider"):
            raise RuntimeError("Server does not advertise definition support")
        await session.notify("textDocument/didOpen", {
            "textDocument": {**document, "languageId": "php", "version": 1, "text": text},
        })
        session.startup_ms["did_open_sent_ms"] = elapsed(launched)
        deadline = time.perf_counter() + timeout
        pending = list(range(len(cases) if all_startup_probes else 1))
        first = {}
        during_index = []
        while pending:
            final_round = session.index_done_at is not None
            remaining = []
            for index in pending:
                params, target, declaration = cases[index]
                started = time.perf_counter()
                locations = await session.request("textDocument/definition", params)
                during_index.append(elapsed(started))
                if target_found(locations, target, declaration, target_check):
                    first[index] = elapsed(launched)
                else:
                    remaining.append(index)
            if final_round or not remaining or time.perf_counter() >= deadline:
                break
            pending = remaining
            if session.index_done_at is None:
                await asyncio.sleep(0.01)
        try:
            await asyncio.wait_for(session.wait_index(), timeout)
        except asyncio.TimeoutError as error:
            raise RuntimeError(f"Index completion notification timed out after {timeout:g} s") from error
        index_ms = (session.index_done_at - launched) * 1000
        covered = []
        missed = []
        for params, target, declaration in cases:
            locations = await session.request("textDocument/definition", params)
            if target_found(locations, target, declaration, target_check):
                covered.append((params, target, declaration))
            else:
                target_line = declaration[0]["line"] if declaration else None
                missed.append((target, target_line, params["position"]["line"]))
        durations = []
        for index in range(queries):
            if not covered:
                break
            params, target, declaration = covered[index % len(covered)]
            started = time.perf_counter()
            locations = await session.request("textDocument/definition", params)
            durations.append(elapsed(started))
            if not target_found(locations, target, declaration, target_check):
                raise RuntimeError(f"Warm definition did not resolve to {target}: {locations}")
    return (info.get("serverInfo"), initialize, first, index_ms, durations, missed,
            session.peak_rss_mib, session.index_counts, during_index, session.startup_ms)


def declaration_span(probe, line, column, target):
    expression = probe.splitlines()[line]
    constructor = re.search(r"\bnew\s+([\w\\]+)\(", expression)
    if constructor:
        name = constructor[1].rsplit("\\", 1)[-1]
        prefix = r"^\s*(?:(?:final|abstract|readonly)\s+)*class\s+"
        suffix = r"\b"
    else:
        name = expression[column:].split("(", 1)[0]
        prefix = r"^\s*(?:(?:public|protected|private|static|final|abstract)\s+)*function\s+&?"
        suffix = r"\s*\("
    pattern = re.compile(prefix + "(" + re.escape(name) + ")" + suffix)
    matches = [(index, candidate, match) for index, candidate in enumerate(target.read_text().splitlines())
               if (match := pattern.match(candidate))]
    if len(matches) != 1:
        raise RuntimeError(f"Expected one declaration for probe {expression!r} in {target}, found {matches}")
    target_line, text, match = matches[0]
    return tuple({**position_at(text, offset), "line": target_line} for offset in match.span(1))


def target_found(locations, uri, declaration=None, target_check="file"):
    if target_check == "declaration-range" and declaration is not None:
        return locations_match(locations, [(uri, *declaration)])
    if isinstance(locations, dict):
        locations = [locations]
    for location in locations or []:
        if location.get("uri", location.get("targetUri")) != uri:
            continue
        selection = location.get("targetSelectionRange", location.get("range"))
        if declaration is None or selection and selection["start"]["line"] == declaration[0]["line"]:
            return True
    return False


def summary(values):
    if not values:
        return {"samples": 0}
    ordered = sorted(values)
    return {
        "samples": len(values), "p50": round(statistics.median(values), 3),
        "p95": round(ordered[math.ceil(0.95 * len(ordered)) - 1], 3),
        "p99": round(ordered[math.ceil(0.99 * len(ordered)) - 1], 3),
    }


def startup_report(runs):
    fields = dict.fromkeys(key for run in runs for key, value in run.items() if value is not None)
    return {
        "startup_phases_ms": {
            key: summary([run[key] for run in runs if run.get(key) is not None])
            for key in fields
        },
        "startup_runs_ms": [
            {key: round(value, 3) if value is not None else None for key, value in run.items()}
            for run in runs
        ],
    }


async def probe_result(session, probe):
    try:
        return probe.matches(await session.request(probe.method, probe.params)), None
    except RequestError as error:
        return False, {"code": error.code, "message": error.message}


def framework_fixture(root, kind, args, workspace):
    from lsp_frameworks import WORKLOADS, composer, composer_framework, recovery
    from lsp_edits import fixture as edit_fixture

    edits = None
    capabilities = None
    if args.workload in ("framework", "edits"):
        path, text, probes = WORKLOADS[kind](root, workspace)
        if args.workload == "edits":
            directory, namespace, symbols = CORPORA[kind]
            file, name = symbols[0]
            framework_class = f"{namespace}\\{name}" if namespace else name
            edits = edit_fixture(workspace, args.edit_cycles, framework_class, root / directory / file)
            capabilities = {"workspace": {"didChangeWatchedFiles": {"dynamicRegistration": True}}}
    elif args.workload == "composer":
        path, text, probes = (composer(root, workspace) if kind == "composer"
                              else composer_framework(kind, root, workspace))
    else:
        path, text, probes = recovery(root, workspace, kind, middle=args.workload == "middle-recovery")
    return path, text, probes, edits, capabilities


async def framework_run(command, root, args, fixture, storage=None):
    from lsp_edits import run_edits

    path, text, probes, edits, capabilities = fixture
    async with benchmark_server(
        command, root, args.timeout, options={"inlayHints": {"returnTypes": True}},
        capabilities=capabilities, storage=storage,
    ) as (session, info, launched, initialize):
        await session.notify("textDocument/didOpen", {"textDocument": {
            "uri": path.as_uri(), "languageId": "php", "version": 1, "text": text,
        }})
        session.startup_ms["did_open_sent_ms"] = elapsed(launched)
        first = {}
        startup_requests = {}
        deadline = time.perf_counter() + args.timeout
        pending = probes if args.all_startup_probes else probes[:1]
        while pending:
            final_round = session.index_done_at is not None
            remaining = []
            for probe in pending:
                started = time.perf_counter()
                indexing = session.index_done_at is None
                matched, error = await probe_result(session, probe)
                if indexing:
                    startup_requests.setdefault(probe.name, []).append(elapsed(started))
                if matched:
                    first[probe.name] = elapsed(launched)
                elif error is None:
                    remaining.append(probe)
            if final_round or not remaining or time.perf_counter() >= deadline:
                break
            pending = remaining
            if session.index_done_at is None:
                await asyncio.sleep(0.01)

        try:
            await asyncio.wait_for(session.wait_index(), args.timeout)
        except asyncio.TimeoutError as error:
            raise RuntimeError(f"Index completion notification timed out after {args.timeout:g} s") from error
        index_ms = (session.index_done_at - launched) * 1000
        verdicts = {}
        covered = []
        for probe in probes:
            matched, error = await probe_result(session, probe)
            verdicts[probe.name] = {"matched": matched, "error": error, "method": probe.method}
            if matched:
                covered.append(probe)
        warm = {}
        for index in range(args.queries if covered else 0):
            probe = covered[index % len(covered)]
            started = time.perf_counter()
            matched, error = await probe_result(session, probe)
            if not matched:
                raise RuntimeError(f"Warm probe {probe.name} stopped matching: {error or 'unexpected result'}")
            warm.setdefault(probe.name, []).append(elapsed(started))
        editing = None
        if edits is not None:
            editing = await run_edits(session, probe_result, edits, args.edit_timeout)
    return {
        "server": info.get("serverInfo"), "initialize_ms": initialize, "first": first,
        "index_done_ms": index_ms, "index_counts": session.index_counts,
        "index_announced_ms": (session.index_announced_at - launched) * 1000
        if session.index_announced_at is not None else None,
        "peak_rss_mib": session.peak_rss_mib, "verdicts": verdicts, "warm": warm,
        "startup_requests": startup_requests,
        "editing": editing,
        "startup_ms": session.startup_ms,
    }


async def framework_runs(commands, root, kind, args):
    phases = ("cold", "restart") if args.restart else ("cold",)
    results = {phase: [[] for _ in commands] for phase in phases}
    for run_number in range(args.runs):
        direction = -1 if (run_number // len(commands)) % 2 else 1
        order = [(run_number + direction * position) % len(commands) for position in range(len(commands))]
        if args.restart:
            with tempfile.TemporaryDirectory(prefix="lsp-framework-probe-", dir=root) as directory:
                fixture = framework_fixture(root, kind, args, Path(directory).resolve())
                for position, index in enumerate(order, 1):
                    with tempfile.TemporaryDirectory(prefix="lsp-bench-restart-") as storage:
                        for phase in phases:
                            sample = await framework_run(commands[index], root, args, fixture, storage)
                            sample["command_position"] = position
                            results[phase][index].append(sample)
        else:
            for position, index in enumerate(order, 1):
                with tempfile.TemporaryDirectory(prefix="lsp-framework-probe-", dir=root) as directory:
                    fixture = framework_fixture(root, kind, args, Path(directory).resolve())
                    sample = await framework_run(commands[index], root, args, fixture)
                    sample["command_position"] = position
                    results["cold"][index].append(sample)
    return results


def framework_comparison(command, root, kind, revision, runs, workload):
    run_count = len(runs)
    probes = {}
    methods = {}
    hits = 0
    for name, probe in runs[0]["verdicts"].items():
        verdicts = [run["verdicts"][name] for run in runs]
        matched = sum(verdict["matched"] for verdict in verdicts)
        hits += matched
        errors = [verdict["error"] for verdict in verdicts if verdict["error"] is not None]
        warm = [sample for run in runs for sample in run["warm"].get(name, [])]
        startup = [run["first"][name] for run in runs if name in run["first"]]
        startup_requests = [
            sample for run in runs for sample in run["startup_requests"].get(name, [])
        ]
        method = probe["method"]
        probes[name] = {
            "method": method, "hits": matched, "total": run_count, "request_errors": errors,
            "first_correct_ms": summary(startup), "warm_ms": summary(warm),
            "startup_request_ms": summary(startup_requests),
        }
        group = methods.setdefault(method, {"hits": 0, "total": 0, "warm_ms": [], "startup_request_ms": []})
        group["hits"] += matched
        group["total"] += run_count
        group["warm_ms"].extend(warm)
        group["startup_request_ms"].extend(startup_requests)
    for group in methods.values():
        group["warm_ms"] = summary(group["warm_ms"])
        group["startup_request_ms"] = summary(group["startup_request_ms"])
    definitions = {name for name, probe in probes.items() if probe["method"] == "textDocument/definition"}
    first_definitions = [[time for name, time in run["first"].items() if name in definitions] for run in runs]
    startup = []
    for run, times in zip(runs, first_definitions):
        first = min(times, default=None)
        startup.append({
            **run["startup_ms"],
            "first_correct_definition_ms": first,
            "first_correct_definition_after_initialize_ms":
                first - run["initialize_ms"] if first is not None else None,
            "index_announced_ms": run["index_announced_ms"],
            "index_done_ms": run["index_done_ms"],
        })
    rss = [run["peak_rss_mib"] for run in runs]
    return {
        "command": command, "server": runs[-1]["server"], "corpus": kind,
        "root": str(root), "revision": revision, "workload": workload,
        "coverage": {"hits": hits, "total": len(probes) * run_count}, "probes": probes, "methods": methods,
        "startup_request_ms": summary([
            sample for run in runs for samples in run["startup_requests"].values() for sample in samples
        ]),
        "warm_ms": summary([
            sample for run in runs for samples in run["warm"].values() for sample in samples
        ]),
        "initialize_ms": summary([run["initialize_ms"] for run in runs]),
        "first_correct_ms": summary([min(run["first"].values()) for run in runs if run["first"]]),
        "first_correct_definition_ms": summary([min(times) for times in first_definitions if times]),
        "first_correct_definition_after_initialize_ms": summary([
            min(times) - run["initialize_ms"]
            for run, times in zip(runs, first_definitions) if times
        ]),
        "index_announced_ms": summary([
            run["index_announced_ms"] for run in runs if run["index_announced_ms"] is not None
        ]),
        "index_done_ms": summary([run["index_done_ms"] for run in runs]),
        "server_reported_index_counts": [run["index_counts"] for run in runs],
        "peak_rss_mib": {**summary(rss), "max": round(max(rss), 3),
                         "runs": [round(peak, 3) for peak in rss]},
        **startup_report(startup),
    }


def edit_comparison(runs, args):
    edits = [run["editing"] for run in runs]
    phases = {}
    for edit in edits:
        for change in edit["changes"]:
            phases.setdefault(change["phase"], []).append(change)
    snapshots = {}
    for phase, changes in phases.items():
        successful = [change for change in changes if change["converged_ms"] is not None]
        snapshots[phase] = {
            "coverage": {"hits": len(successful), "total": len(changes)},
            "converged_ms": summary([change["converged_ms"] for change in successful]),
            "first_expected_ms": summary([change["first_expected_ms"] for change in changes
                                          if change["first_expected_ms"] is not None]),
            "obsolete_hits": sum(change["obsolete_hits"] for change in changes),
            "obsolete_queries": sum(change["obsolete_queries"] for change in changes),
            "attempts": sum(change["attempts"] for change in changes),
            "control_ms": summary([sample for change in changes for sample in change["control_ms"]]),
            "control_coverage": {"hits": sum(change["control_hits"] for change in changes),
                                 "total": sum(len(change["control_ms"]) for change in changes)},
        }
    final = [verdict for edit in edits for verdict in edit["final"].values()]
    return {
        "cycles_per_run": args.edit_cycles, "timeout_seconds": args.edit_timeout,
        "control_probe": edits[0]["control_probe"],
        "initial_coverage": {"hits": sum(edit["initial"]["matched"] for edit in edits), "total": len(edits)},
        "final_coverage": {"hits": sum(verdict["matched"] for verdict in final), "total": len(final)},
        "phases": snapshots, "runs": edits,
    }


def common_warm_samples(command_runs):
    runs = [run for samples in command_runs for run in samples]
    names = [
        name for name in runs[0]["verdicts"]
        if all(run["verdicts"][name]["matched"] for run in runs)
    ]
    # A probe must have the same weight in all commands even if other
    # commands have fewer successful probes to cycle through.
    samples_per_run = {
        name: min(len(run["warm"].get(name, ())) for run in runs) for name in names
    }
    return samples_per_run


def performance_gate(baseline, candidate, percent):
    metrics = {}
    checks = (
        ("index_p50_ms", baseline["index_done_ms"].get("p50"), candidate["index_done_ms"].get("p50"), 25),
        ("matched_warm_p95_ms", baseline["common_warm"]["ms"].get("p95"),
         candidate["common_warm"]["ms"].get("p95"), 0.1),
        ("peak_rss_mib", baseline["peak_rss_mib"]["max"], candidate["peak_rss_mib"]["max"], 8),
    )
    for name, before, after, tolerance in checks:
        limit = before + max(tolerance, before * percent / 100) if before is not None else None
        metrics[name] = {
            "baseline": before, "candidate": after, "limit": limit,
            "passed": limit is not None and after is not None and after <= limit,
        }
    lost = {
        name: {"baseline": probe["hits"], "candidate": candidate["probes"][name]["hits"]}
        for name, probe in baseline["probes"].items()
        if candidate["probes"][name]["hits"] < probe["hits"]
    }
    return {
        "baseline_sha256": baseline["command_identity"]["sha256"],
        "max_regression_percent": percent, "coverage_losses": lost, "metrics": metrics,
        "passed": not lost and all(metric["passed"] for metric in metrics.values()),
    }


def common_edit_samples(command_runs):
    """Match each edit and control poll by run, sequence, phase and attempt."""
    all_phases = [{} for _ in command_runs]
    for runs in zip(*command_runs, strict=True):
        for changes in zip(*(run["editing"]["changes"] for run in runs), strict=True):
            phase = changes[0]["phase"]
            if any(change["phase"] != phase for change in changes):
                raise RuntimeError("Mismatched edit sequences across commands")
            converged = all(change["converged_ms"] is not None for change in changes)
            matching_attempts = [
                index for index, matches in enumerate(zip(*(c["control_matched"] for c in changes)))
                if all(matches)
            ]
            for phases, change in zip(all_phases, changes, strict=True):
                data = phases.setdefault(phase, {
                    "converged_edits": 0, "total_edits": 0,
                    "converged_ms": [], "first_control_ms": [], "control_ms": [],
                })
                data["total_edits"] += 1
                if converged:
                    data["converged_edits"] += 1
                    data["converged_ms"].append(change["converged_ms"])
                if matching_attempts and matching_attempts[0] == 0:
                    data["first_control_ms"].append(change["control_ms"][0])
                data["control_ms"].extend(change["control_ms"][i] for i in matching_attempts)
    return [
        {
            phase: {
                "coverage": {"hits": data["converged_edits"], "total": data["total_edits"]},
                **{key: summary(data[key]) for key in ("converged_ms", "first_control_ms", "control_ms")},
            }
            for phase, data in phases.items()
        }
        for phases in all_phases
    ]


def file_digest(path):
    with Path(path).open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def command_identity(command, version):
    entry = shlex.split(command)[0]
    executable = shutil.which(entry)
    if executable is None:
        raise RuntimeError(f"Executable not found: {entry}")
    path = Path(executable).resolve()
    return {"entrypoint": str(path), "sha256": file_digest(path), "version": version}


async def main(stack):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--command", action="append", help="stdio command, repeat to compare")
    parser.add_argument("--command-version", action="append",
                        help="version or build identifier, one per command in command order")
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--queries", type=int, default=30)
    parser.add_argument("--timeout", type=float, default=15)
    parser.add_argument("--target-check", choices=("file", "declaration-range", "declaration-start"),
                        default="file", help="required precision of the definition target")
    parser.add_argument("--workload", choices=("classes", "calls", "chains", "framework", "edits", "recovery", "middle-recovery", "composer"), default="classes")
    parser.add_argument("--edit-cycles", type=int, default=8,
                        help="edit sequences per process with --workload edits")
    parser.add_argument("--edit-timeout", type=float, default=2,
                        help="convergence polling deadline in seconds per edit")
    parser.add_argument("--require-coverage", action="store_true",
                        help="exit with status 1 if any measured probe misses")
    parser.add_argument("--max-regression-percent", type=float,
                        help="gate a framework or Composer candidate against the first command on the same machine")
    parser.add_argument("--all-startup-probes", action="store_true",
                        help="poll each probe during startup until it resolves or indexing completes")
    parser.add_argument("--corpus", nargs=2, action="append", metavar=("NAME", "ROOT"),
                        help=f"checkout of {', '.join((*CORPORA, 'composer'))}. Repeatable.")
    parser.add_argument("--restart", action="store_true",
                        help="pair each framework or Composer run with a restart using the same workspace and storage")
    args = parser.parse_args()
    if args.restart and args.workload not in ("framework", "composer"):
        parser.error("--restart requires --workload framework or composer")
    if min(args.runs, args.queries, args.timeout, args.edit_cycles, args.edit_timeout) <= 0:
        parser.error("runs, queries, edits and timeouts must be positive")
    commands = args.command or [DEFAULT_COMMAND]
    if args.max_regression_percent is not None and (
        args.workload not in ("framework", "composer") or len(commands) != 2
        or not math.isfinite(args.max_regression_percent) or args.max_regression_percent < 0
    ):
        parser.error("--max-regression-percent requires a finite nonnegative percentage, "
                     "--workload framework or composer, and two commands ordered baseline then candidate")
    versions = args.command_version or [None] * len(commands)
    if len(versions) != len(commands):
        parser.error("supply one --command-version per command")
    identities = [command_identity(command, version) for command, version in zip(commands, versions)]
    runner = Path(__file__).resolve()
    environment = {
        "platform": platform.platform(), "machine": platform.machine(),
        "python": platform.python_version(), "server_storage": "fresh-per-run",
        "runner_sha256": {
            path.name: file_digest(path)
            for path in (runner, runner.with_name("lsp_edits.py"), runner.with_name("lsp_frameworks.py"))
        },
        "runs": args.runs, "queries": args.queries, "timeout_seconds": args.timeout,
        "all_startup_probes": args.all_startup_probes,
    }
    passed = True
    budget_passed = True
    for kind, path in args.corpus or [(None, stack.enter_context(exported("crates/php-analyzer/tests/fixtures/mod.rs")))]:
        if args.workload == "composer":
            if kind not in (*CORPORA, "composer"):
                parser.error("--workload composer requires --corpus NAME ROOT for an installed framework or composer")
        elif kind is not None and kind not in CORPORA:
            parser.error(f"unknown corpus: {kind}")
        root = Path(path).resolve()
        if kind is None and args.workload != "classes":
            parser.error(f"--workload {args.workload} requires at least one --corpus")
        if args.workload == "composer":
            try:
                packages = installed_packages(root)
                revision = "composer.lock:" + file_digest(root / "composer.lock")
                composer_install = {
                    "manifest_sha256": file_digest(root / "composer.json"),
                    "packages": len(packages),
                    "registry_sha256": file_digest(root / "vendor/composer/installed.json"),
                }
            except (OSError, ValueError, KeyError) as error:
                parser.error(f"invalid Composer install under {root}: {error}")
        else:
            composer_install = None
            revision = subprocess.run(
                ["git", "-C", str(root), "rev-parse", "HEAD"], capture_output=True, text=True
            ).stdout.strip() or None
        if args.workload in ("framework", "edits", "recovery", "middle-recovery", "composer"):
            for phase, runs in (await framework_runs(commands, root, kind, args)).items():
                common = common_warm_samples(runs) if len(commands) > 1 else None
                common_edits = common_edit_samples(runs) if args.workload == "edits" and len(commands) > 1 else None
                baseline = None
                for index, (command, samples) in enumerate(zip(commands, runs)):
                    result = framework_comparison(command, root, kind, revision, samples, args.workload)
                    result["command_identity"] = identities[index]
                    result["environment"] = environment
                    if composer_install is not None:
                        result["composer_install"] = composer_install
                    if args.restart:
                        result["storage_phase"] = phase
                        result["environment"] = {
                            **environment, "server_storage": "reused-after-shutdown" if phase == "restart"
                            else "fresh-per-pair",
                        }
                    result["run_command_positions"] = [sample["command_position"] for sample in samples]
                    if common is not None:
                        result["common_warm"] = {
                            "samples_per_run_by_probe": common,
                            "ms": summary([
                                sample for run in samples for name, count in common.items() if count
                                for sample in run["warm"][name][:count]
                            ]),
                        }
                    if args.workload == "edits":
                        editing = edit_comparison(samples, args)
                        result["editing"] = editing
                        if common_edits is not None:
                            editing["common"] = common_edits[index]
                        coverage = [editing["initial_coverage"], editing["final_coverage"]]
                        coverage.extend(
                            phase[key] for phase in editing["phases"].values()
                            for key in ("coverage", "control_coverage")
                        )
                        passed = passed and all(item["hits"] == item["total"] for item in coverage)
                    if args.max_regression_percent is not None:
                        if baseline is None:
                            baseline = result
                        else:
                            gate = performance_gate(baseline, result, args.max_regression_percent)
                            result["performance_gate"] = gate
                            budget_passed = budget_passed and gate["passed"]
                    print(json.dumps(result), flush=True)
                    passed = passed and result["coverage"]["hits"] == result["coverage"]["total"]
            continue
        workload = corpus_input(root, kind, args.workload)
        if not all(path.is_file() for _, _, path in workload[2]):
            parser.error(f"missing probe targets under {root}")
        for command, identity in zip(commands, identities):
            init, first, indexed, warm, peaks, misses, counts, during, startup = ([] for _ in range(9))
            probe_count = len(workload[2]) if args.all_startup_probes else 1
            startup_by_probe = [[] for _ in range(probe_count)]
            for _ in range(args.runs):
                info, initialized, ready, index_ms, queries, missed, rss, index_counts, cold, phases = await run(
                    command, root, workload, args.timeout, args.queries, args.target_check,
                    args.all_startup_probes
                )
                init.append(initialized)
                first_definition = min(ready.values(), default=None)
                startup.append({
                    **phases,
                    "first_correct_definition_ms": first_definition,
                    "first_correct_definition_after_initialize_ms":
                        first_definition - initialized if first_definition is not None else None,
                    "index_done_ms": index_ms,
                })
                if ready:
                    first.append(first_definition)
                for index, duration in ready.items():
                    startup_by_probe[index].append(duration)
                indexed.append(index_ms)
                warm.extend(queries)
                peaks.append(rss)
                misses.extend(missed)
                counts.append(index_counts)
                during.extend(cold)
            if misses:
                passed = False
            total = len(workload[2]) * args.runs
            print(json.dumps({
                "command": command, "server": info, "corpus": kind or "fixture",
                "command_identity": identity, "environment": environment,
                "root": str(root), "revision": revision, "target_check": args.target_check,
                "workload": args.workload,
                "definition_coverage": {"hits": total - len(misses), "total": total,
                                        "missed_uris": sorted({uri for uri, _, _ in misses}),
                                        "missed_probes": [{"uri": uri, "target_line": target_line, "source_line": source_line}
                                                          for uri, target_line, source_line in sorted(set(misses))]},
                "initialize_ms": summary(init), "first_correct_definition_ms": summary(first),
                "startup_probes": [
                    {"source_line": line, "source_column": column, "target_uri": target.as_uri(),
                     "runs": args.runs, "first_correct_definition_ms": summary(durations)}
                    for (line, column, target), durations in zip(workload[2], startup_by_probe)
                ],
                "index_done_ms": summary(indexed), "server_reported_index_counts": counts,
                "startup_definition_ms": summary(during), "warm_definition_ms": summary(warm),
                "peak_rss_mib": {**summary(peaks), "max": round(max(peaks), 3),
                                 "runs": [round(peak, 3) for peak in peaks]},
                **startup_report(startup),
            }), flush=True)
    return 0 if budget_passed and (passed or not args.require_coverage) else 1


if __name__ == "__main__":
    try:
        with ExitStack() as stack:
            sys.exit(asyncio.run(main(stack)))
    except (RuntimeError, OSError) as error:
        raise SystemExit(str(error)) from error
