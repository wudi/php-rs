"""Measure cross-file definition convergence while an editor changes a workspace."""
import asyncio
from dataclasses import dataclass
from pathlib import Path
import re
import time

from lsp_frameworks import Probe, definition, location, position_at, request


@dataclass(frozen=True)
class Revision:
    source: str
    definition: Probe
    absent: Probe


@dataclass(frozen=True)
class EditFixture:
    provider: Path
    consumer: Path
    source: str
    revisions: list[Revision]
    control: Probe


def method_location_matches(result, target):
    """Accept the name selection or the declaration range on its exact line."""
    items = [result] if isinstance(result, dict) else result or []
    if len(items) != 1:
        return False
    item, = items
    uri, start, end = target
    span = item.get("targetSelectionRange", item.get("range"))
    return (item.get("targetUri", item.get("uri")) == uri
            and span is not None
            and span["start"]["line"] == start["line"]
            and span["start"]["character"] <= start["character"]
            and (span["end"]["line"], span["end"]["character"]) >= (end["line"], end["character"]))


def fixture(workspace, cycles, framework_class, framework_path):
    provider = workspace / "edit-provider.php"
    consumer = workspace / "edit-consumer.php"
    names = [f"revision{index}" for index in range(1 + cycles * 3)]
    source = r"""<?php
function inspectEditTarget(\LspBenchEdits\Target $target): void {
""" + "".join(f"    $target->{name}();\n" for name in names) + "}\n"
    source += f"function inspectFramework(\\{framework_class} $value): void {{}}\n"
    class_name = framework_class.rsplit("\\", 1)[-1]
    framework_source = framework_path.read_text(encoding="utf-8")
    declaration = re.search(r"\bclass\s+" + re.escape(class_name) + r"\b", framework_source)
    if not declaration:
        raise ValueError(f"Missing {framework_class} declaration in {framework_path}")
    control = definition("framework_class_definition", request(consumer, source, f"\\{framework_class} $value", 1),
                         location(framework_path, framework_source, declaration[0], class_name),
                         single=True)
    revisions = []
    for index, name in enumerate(names):
        body = "<?php\nnamespace LspBenchEdits;\nclass Target {\n" + "\n" * (index % 4)
        body += f"    public function {name}(): int {{ return {index}; }}\n}}\n"
        query = request(consumer, source, f"->{name}()", 2)
        target = location(provider, body, f"function {name}(", name)
        revisions.append(Revision(
            body,
            Probe(name, "textDocument/definition", query,
                  lambda result, target=target: method_location_matches(result, target)),
            Probe(name, "textDocument/definition", query, lambda result: not result),
        ))
    provider.write_text(revisions[0].source, encoding="utf-8")
    return EditFixture(provider, consumer, source, revisions, control)


def document(path, source, version=1):
    return {"textDocument": {
        "uri": path.as_uri(), "languageId": "php", "version": version, "text": source,
    }}


async def observe(session, probe_result, started, timeout, phase, current, obsolete, control):
    first_expected_ms = None
    obsolete_hits = 0
    obsolete_queries = 0
    attempts = 0
    errors = []
    control_ms = []
    control_matched = []
    converged = None
    while True:
        attempts += 1
        current_ok = True
        if current is not None:
            current_ok, error = await probe_result(session, current)
            if error is not None:
                errors.append(error)
            if current_ok and first_expected_ms is None:
                first_expected_ms = (time.perf_counter() - started) * 1000

        absent = True
        for probe in obsolete:
            obsolete_queries += 1
            matched, error = await probe_result(session, probe)
            absent &= matched
            if error is not None:
                errors.append(error)
            elif not matched:
                obsolete_hits += 1
        observed_ms = (time.perf_counter() - started) * 1000
        if current_ok and absent:
            if observed_ms <= timeout * 1000:
                converged = observed_ms
            if first_expected_ms is None:
                first_expected_ms = observed_ms

        # The same existing framework query runs between publication checks
        # so latency of unrelated editor requests is measured independently.
        control_started = time.perf_counter()
        control_ok, error = await probe_result(session, control)
        control_ms.append((time.perf_counter() - control_started) * 1000)
        control_matched.append(control_ok)
        if error is not None:
            errors.append(error)
        if converged is not None or errors or time.perf_counter() - started >= timeout:
            break
        await asyncio.sleep(0.005)
    return {
        "phase": phase, "converged_ms": converged, "first_expected_ms": first_expected_ms,
        "attempts": attempts, "obsolete_hits": obsolete_hits, "obsolete_queries": obsolete_queries,
        "elapsed_ms": (time.perf_counter() - started) * 1000, "errors": errors,
        "control_ms": control_ms, "control_hits": sum(control_matched),
        "control_matched": control_matched,
    }


async def run_edits(session, probe_result, edits, timeout):
    await session.notify("textDocument/didOpen", document(edits.consumer, edits.source))
    initial = edits.revisions[0]
    current = initial
    initial_ok, initial_error = await probe_result(session, initial.definition)
    provider = {"uri": edits.provider.as_uri()}
    changes = []

    async def record(phase, started, expected, *obsolete):
        sample = await observe(session, probe_result, started, timeout, phase, expected, obsolete, edits.control)
        changes.append(sample)

    async def watched(kind):
        await session.notify("workspace/didChangeWatchedFiles", {"changes": [{**provider, "type": kind}]})

    for offset in range(1, len(edits.revisions), 3):
        buffer, disk, created = edits.revisions[offset:offset + 3]
        await session.notify("textDocument/didOpen", document(edits.provider, current.source))
        # Leave the first three lines intact to exercise incremental changes.
        started = time.perf_counter()
        change = {"range": {
            "start": {"line": 3, "character": 0},
            "end": position_at(current.source, len(current.source)),
        }, "text": "".join(buffer.source.splitlines(keepends=True)[3:])}
        await session.notify("textDocument/didChange", {
            "textDocument": {**provider, "version": 2}, "contentChanges": [change],
        })
        await record("buffer_edit", started, buffer.definition, current.absent)

        started = time.perf_counter()
        await session.notify("textDocument/didClose", {"textDocument": provider})
        await record("buffer_close", started, current.definition, buffer.absent)

        started = time.perf_counter()
        edits.provider.write_text(disk.source, encoding="utf-8")
        await watched(2)
        await record("disk_edit", started, disk.definition, current.absent, buffer.absent)

        started = time.perf_counter()
        edits.provider.unlink()
        await watched(3)
        await record("disk_delete", started, None, disk.absent)

        started = time.perf_counter()
        edits.provider.write_text(created.source, encoding="utf-8")
        await watched(1)
        await record("disk_create", started, created.definition, disk.absent)
        current = created
    final = {}
    for revision in edits.revisions:
        probe = revision.definition if revision is current else revision.absent
        matched, error = await probe_result(session, probe)
        final[probe.name] = {"matched": matched, "error": error}
    return {
        "control_probe": edits.control.name,
        "initial": {"matched": initial_ok, "error": initial_error},
        "changes": changes, "final": final,
    }
