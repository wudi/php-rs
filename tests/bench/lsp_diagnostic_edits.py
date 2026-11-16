#!/usr/bin/env python3
"""Measure workspace diagnostics and definition requests during incremental edits."""
import argparse
import asyncio
import hashlib
import json
import time
from pathlib import Path

from lsp import CORPORA, DEFAULT_COMMAND, benchmark_server, command_identity, file_digest, summary


def missing_name(version):
    return f"DiagnosticEditMissing{version:06d}"


class Pull:
    def __init__(self, session):
        session.request_id += 1
        self.id = session.request_id
        self.token = f"diagnostic-edits-{self.id}"
        self.start = time.perf_counter()
        self.items = []
        self.reply = None
        self.elapsed_ms = None

    async def start_request(self, session):
        await session.send({"id": self.id, "method": "workspace/diagnostic", "params": {
            "previousResultIds": [], "partialResultToken": self.token,
        }})

    def accept(self, reply):
        if reply.get("method") == "$/progress" and reply["params"]["token"] == self.token:
            self.items.extend(reply["params"]["value"]["items"])
        elif "method" not in reply and reply.get("id") == self.id:
            self.reply = reply
            self.elapsed_ms = (time.perf_counter() - self.start) * 1000
            self.items.extend(reply.get("result", {}).get("items", []))
        else:
            return False
        return True

    def checked_items(self, uri):
        reports = {item["uri"]: item for item in self.items}
        if len(reports) != len(self.items) or uri not in reports:
            raise RuntimeError("Expected unique workspace reports and an open-buffer report")
        open_report = reports.pop(uri)
        version = open_report["version"]
        diagnostics = open_report["items"]
        if len(diagnostics) != 1 or missing_name(version) not in diagnostics[0]["message"]:
            raise RuntimeError(f"Diagnostics do not match open version {version}: {diagnostics}")
        encoded = json.dumps(reports, sort_keys=True, separators=(",", ":")).encode()
        return version, len(reports), hashlib.sha256(encoded).hexdigest()


async def sample(command, root, corpus, args):
    directory, namespace, entries = CORPORA[corpus]
    filename, name = entries[0]
    fqn = f"{namespace}\\{name}" if namespace else name
    target = (root / directory / filename).as_uri()
    uri = (root / "__virtual_lsp_diagnostic_edit.php").as_uri()
    document = {"uri": uri}
    constructor = f"new \\{fqn}();"
    source = f"<?php\n{constructor}\nnew {missing_name(1)}();\n"
    query = {"textDocument": document, "position": {"line": 1, "character": 5}}
    diagnostics = {"undefinedClass": True, "undefinedVariable": args.parse_closed}
    capabilities = {"textDocument": {"diagnostic": {}}}
    async with benchmark_server(command, root, args.timeout, {"diagnostics": diagnostics},
                                capabilities) as (session, info, launched, _):
        provider = info["capabilities"].get("diagnosticProvider") or {}
        if not provider.get("workspaceDiagnostics"):
            raise RuntimeError("Server does not offer workspace diagnostics")
        await asyncio.wait_for(session.wait_index(), args.timeout)
        index_done_ms = (session.index_done_at - launched) * 1000
        await session.notify("textDocument/didOpen", {"textDocument": {
            **document, "text": source, "languageId": "php", "version": 1,
        }})
        pull = Pull(session)
        await pull.start_request(session)
        release = asyncio.Event()
        control = None
        committed_version = 1
        control_ms = []
        during_ms = []

        async def edit():
            nonlocal control
            for version in range(2, args.edits + 2):
                await asyncio.sleep(args.interval_ms / 1000)
                await session.notify("textDocument/didChange", {
                    "textDocument": {**document, "version": version},
                    "contentChanges": [{"range": {
                        "start": {"line": 2, "character": 4},
                        "end": {"line": 2, "character": 4 + len(missing_name(version))},
                    }, "text": missing_name(version)}],
                })
                session.request_id += 1
                control = (session.request_id, version, time.perf_counter())
                await session.send({"id": control[0], "method": "textDocument/definition", "params": query})
                await release.wait()
                release.clear()

        async def receive():
            nonlocal committed_version
            while pull.reply is None or len(control_ms) < args.edits:
                reply = await session.receive()
                if pull.accept(reply):
                    continue
                if control and "method" not in reply and reply.get("id") == control[0]:
                    duration = (time.perf_counter() - control[2]) * 1000
                    locations = reply.get("result") or []
                    if isinstance(locations, dict):
                        locations = [locations]
                    if not any(location.get("targetUri", location.get("uri")) == target
                               for location in locations):
                        raise RuntimeError(f"Definition failed after edit {control[1]}: {reply}")
                    control_ms.append(duration)
                    if pull.reply is None:
                        during_ms.append(duration)
                    committed_version = control[1]
                    release.set()
                else:
                    await session.handle(reply)

        try:
            async with asyncio.timeout(args.timeout), asyncio.TaskGroup() as tasks:
                tasks.create_task(edit())
                tasks.create_task(receive())
        except TimeoutError as error:
            raise RuntimeError(
                f"{corpus} concurrent pull stalled at version {committed_version}, "
                f"reports={len(pull.items)}, workspace_finished={pull.reply is not None}"
            ) from error
        concurrent_error = pull.reply.get("error")
        if concurrent_error and (concurrent_error["code"] != -32802
                                 or not concurrent_error.get("data", {}).get("retriggerRequest")):
            raise RuntimeError(f"Unexpected workspace error: {concurrent_error}")

        stable = Pull(session)
        await stable.start_request(session)
        async with asyncio.timeout(args.timeout):
            while stable.reply is None:
                reply = await session.receive()
                if not stable.accept(reply):
                    await session.handle(reply)
        if stable.reply.get("error"):
            raise RuntimeError(f"Workspace pull after edits failed: {stable.reply['error']}")
        version, closed_files, digest = stable.checked_items(uri)
        if version != committed_version:
            raise RuntimeError(f"Workspace reported buffer version {version} after version {committed_version}")
        concurrent_version = None
        if not concurrent_error:
            concurrent_version, count, concurrent_digest = pull.checked_items(uri)
            if (count, concurrent_digest) != (closed_files, digest):
                raise RuntimeError("Closed file diagnostics changed during local edits")

    result = {
        "server": info.get("serverInfo"), "indexed": session.index_counts,
        "index_done_ms": round(index_done_ms, 3),
        "concurrent_ms": round(pull.elapsed_ms, 3), "concurrent_error": concurrent_error,
        "concurrent_buffer_version": concurrent_version, "concurrent_reports": len(pull.items),
        "stable_ms": round(stable.elapsed_ms, 3), "stable_buffer_version": version,
        "closed_files": closed_files, "closed_digest": digest,
        "definition_ms": summary(control_ms), "definition_during_pull_ms": summary(during_ms),
        "definition_during_pull_samples_ms": [round(sample, 6) for sample in during_ms],
        "peak_rss_mib": session.peak_rss_mib,
    }
    if args.include_closed_diagnostics:
        result["closed_diagnostics"] = {
            item["uri"]: item["items"] for item in stable.items
            if item["uri"] != uri and item["items"]
        }
    return result


async def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--command", action="append")
    parser.add_argument("--corpus", nargs=2, action="append", required=True, metavar=("NAME", "ROOT"))
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--edits", type=int, default=100)
    parser.add_argument("--interval-ms", type=float, default=5)
    parser.add_argument("--timeout", type=float, default=30)
    parser.add_argument("--parse-closed", action="store_true", help="also enable undefined-variable diagnostics")
    parser.add_argument("--include-closed-diagnostics", action="store_true",
                        help="include each closed file with nonempty diagnostics in the results")
    parser.add_argument("--allow-diagnostic-changes", action="store_true",
                        help="check diagnostic stability separately for each command")
    args = parser.parse_args()
    if min(args.runs, args.edits, args.interval_ms, args.timeout) <= 0:
        parser.error("runs, edits, interval and timeout must be positive")
    commands = args.command or [DEFAULT_COMMAND]
    identities = [command_identity(command, None) for command in commands]
    driver = file_digest(__file__)
    for corpus, path in args.corpus:
        if corpus not in CORPORA:
            parser.error(f"unknown corpus: {corpus}")
        root = Path(path).resolve()
        expected_files = None
        expected_digests = {}
        for run in range(args.runs):
            for offset in range(len(commands)):
                i = (run + offset) % len(commands)
                result = await sample(commands[i], root, corpus, args)
                files = (result["indexed"], result["closed_files"])
                if expected_files is not None and files != expected_files:
                    raise RuntimeError(f"Index or closed file coverage changed for {corpus}")
                expected_files = files
                digest = result["closed_digest"]
                key = i if args.allow_diagnostic_changes else 0
                if digest != expected_digests.setdefault(key, digest):
                    raise RuntimeError(f"Closed diagnostics changed for {corpus}")
                print(json.dumps({
                    "corpus": corpus, "command": commands[i], "command_identity": identities[i],
                    "driver_sha256": driver, "run": run + 1, "edits": args.edits,
                    "interval_ms": args.interval_ms, "parse_closed": args.parse_closed, **result,
                }), flush=True)


if __name__ == "__main__":
    asyncio.run(main())
