#!/usr/bin/env python3
"""Compare native Composer index resolution, caching, and checksum handling."""

import argparse
from collections import Counter
from datetime import datetime, timedelta, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import hashlib
import json
import os
from pathlib import Path
import shutil
import ssl
import subprocess
import tempfile
import threading
import time
from urllib.parse import parse_qs


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("phar", type=Path)
    parser.add_argument("--php", default=shutil.which("php"))
    parser.add_argument("--php-rs", default=Path("target/release/php-rs"), type=Path)
    args = parser.parse_args()
    commands = {
        "official": [args.php, str(args.phar.resolve(strict=True))],
        "rust": [str(args.php_rs.resolve(strict=True)), "composer"],
    }
    with tempfile.TemporaryDirectory(prefix="composer-repository-") as tmp:
        serve(Path(tmp).resolve(), commands)


def serve(root, commands):
    def package(name, **fields):
        return {"name": f"fixture/{name}", "version": "1.0.0", "type": "metapackage", **fields}

    app = package("app", require={"fixture/core": "^1", "fixture/tools": "^1"})
    core = package("core")
    tools = package("tools")
    encode = lambda value: json.dumps(value, separators=(",", ":")).encode()

    def snapshot(package):
        return encode({"packages": {package["name"]: {package["version"]: package}}})

    def index(shards):
        return encode({"packages": {"fixture/app": {"1.0.0": app}},
                       "includes": {name: {"sha1": hashlib.sha1(content).hexdigest()}
                                    for name, content in shards.items()}})

    shards = {"one.json": snapshot(core), "two.json": snapshot(tools)}
    bodies = {"/repo/packages.json": index(shards)}
    bodies.update({f"/repo/{name}": contents for name, contents in shards.items()})
    stats = Counter()
    active = 0
    peak = 0
    guard = threading.Lock()
    slow_pair = set()
    started = set()
    ready = threading.Event()
    expired = []
    post_batches = []
    post_error = False
    advisory = {"advisoryId": "PKSA-fixture-api", "affectedVersions": ">=1.2.0,<2.0.0"}
    timestamp = "Sat, 14 Nov 2026 00:00:00 GMT"

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            if self.path in {"/audit-filter-api", "/update-filter-api"}:
                assert self.headers.get_content_type() == "application/json"
                payload = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                assert set(payload["packages"]) == {"pkg://composer/fixture/app", "pkg://composer/fixture/tools"}
                assert payload["lists"] == ["malware"]
                with guard:
                    stats[self.path] += 1
                payload = bodies.get(self.path)
                if payload is None:
                    self.send_error(404)
                    return
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)
                return
            assert self.path == "/advisories"
            assert self.headers.get_content_type() == "application/x-www-form-urlencoded"
            body = self.rfile.read(int(self.headers["Content-Length"])).decode()
            parameters = parse_qs(body)
            assert set(parameters) == {f"packages[{i}]" for i in range(len(parameters))}
            names = {value[0] for value in parameters.values()}
            with guard:
                post_batches.append(names)
            if post_error:
                self.send_error(503)
                return
            result = encode({"advisories": {"fixture/app": [advisory]}
                             if "fixture/app" in names else {}})
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(result)))
            self.end_headers()
            self.wfile.write(result)

        def do_GET(self):
            nonlocal active, peak
            with guard:
                stats[self.path] += 1
                active += 1
                peak = max(peak, active)
            try:
                if self.path not in bodies:
                    self.send_error(404)
                    return
                if self.headers.get("If-Modified-Since") == timestamp:
                    with guard:
                        stats["304"] += 1
                    self.send_response(304)
                    self.end_headers()
                    return
                if self.path in slow_pair:
                    with guard:
                        started.add(self.path)
                        if started == slow_pair:
                            ready.set()
                    if not ready.wait(timeout=2):
                        with guard:
                            expired.append(self.path)
                if not self.path.endswith("packages.json"):
                    time.sleep(0.10)
                payload = bodies[self.path]
                self.send_response(200)
                self.send_header("Last-Modified", timestamp)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)
            finally:
                with guard:
                    active -= 1

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            address = f"http://127.0.0.1:{server.server_port}/repo"
            manifest = {
                "name": "fixture/root",
                "require": {"fixture/app": "^1"},
                "config": {"secure-http": False},
                "repositories": [{"packagist.org": False}, {"type": "composer", "url": address}],
            }
            baseline = None
            for producer, consumer in [("official", "rust"), ("rust", "official")]:
                project = root / producer
                project.mkdir()
                (project / "composer.json").write_text(json.dumps(manifest))
                cache = project / "cache"
                with guard:
                    peak = 0
                    stats.clear()
                start = time.perf_counter()
                cold = run(commands[producer], project, cache)
                cold_seconds = time.perf_counter() - start
                if baseline is None:
                    baseline = cold
                assert cold == baseline
                with guard:
                    assert stats["/repo/one.json"] == stats["/repo/two.json"] == 1
                    if producer == "rust":
                        assert peak >= 2, peak
                lock = project / "composer.lock"
                lock.unlink()
                start = time.perf_counter()
                warm = run(commands[producer], project, cache)
                warm_seconds = time.perf_counter() - start
                print(f"{producer}: cold {cold_seconds:.3f}s, revalidated {warm_seconds:.3f}s", flush=True)
                assert warm == baseline
                with guard:
                    assert stats["304"] == 1, stats
                    assert stats["/repo/one.json"] == stats["/repo/two.json"] == 1
                    before = stats.copy()
                lock.unlink()
                assert run(commands[consumer], project, cache, offline=True) == baseline
                with guard:
                    assert stats == before

            skewed_shards = {
                f"{i:02}.json": snapshot(package(f"shard-{i}"))
                for i in range(8)
            }
            bodies["/skewed/packages.json"] = index(skewed_shards)
            bodies.update({f"/skewed/{name}": content for name, content in skewed_shards.items()})
            skewed = dict(
                manifest,
                require={f"fixture/shard-{i}": "*" for i in range(8)},
                repositories=[
                    {"packagist.org": False},
                    {"type": "composer", "url": f"http://127.0.0.1:{server.server_port}/skewed"},
                ],
            )
            results = []
            for label, command in commands.items():
                project = root / f"skewed-{label}"
                project.mkdir()
                (project / "composer.json").write_text(json.dumps(skewed))
                if label == "rust":
                    slow_pair.update(("/skewed/00.json", "/skewed/01.json"))
                results.append(run(command, project, project / "cache", parallel=2))
                if label == "rust":
                    with guard:
                        assert ready.is_set() and not expired, expired
                    slow_pair.clear()
            assert results[0] == results[1]
            print("Two workers start adjacent slow metadata requests concurrently")

            project = root / "bad-include"
            project.mkdir()
            (project / "composer.json").write_text(json.dumps(manifest))
            bodies["/repo/two.json"] = snapshot(package("unexpected"))
            error = run(commands["rust"], project, project / "cache", error=True)
            assert "checksum mismatch" in error
            assert not (project / "composer.lock").exists()

            provider_app = package("provider-app", require={"bower-asset/example": "dev-main"})
            asset = {"name": "bower-asset/example", "version": "dev-main", "type": "metapackage"}
            asset_body = snapshot(asset)
            asset_hash = hashlib.sha256(asset_body).hexdigest()
            listing_body = encode({"providers": {
                asset["name"]: {"sha256": asset_hash},
                "bower-asset/unused": {"sha256": "0" * 64},
            }})
            listing_hash = hashlib.sha256(listing_body).hexdigest()
            include_body = encode({"provider-includes": {
                "p/provider-assets/%hash%.json": {"sha256": listing_hash},
            }})
            include_hash = hashlib.sha256(include_body).hexdigest()
            provider_paths = {
                f"/providers/p/provider-latest/{include_hash}.json": include_body,
                f"/providers/p/provider-assets/{listing_hash}.json": listing_body,
                f"/providers/p/{asset['name']}/{asset_hash}.json": asset_body,
            }
            bodies.update(provider_paths)
            bodies["/providers/packages.json"] = encode({
                "providers-url": "/providers/p/%package%/%hash%.json",
                "provider-includes": {"p/provider-latest/%hash%.json": {"sha256": include_hash}},
                "available-package-patterns": ["bower-asset/*", "npm-asset/*"],
            })
            provider_manifest = dict(
                manifest,
                require={"fixture/provider-app": "*"},
                repositories=[
                    {"packagist.org": False},
                    {"type": "composer", "url": f"http://127.0.0.1:{server.server_port}/providers"},
                    {"type": "package", "package": provider_app},
                ],
            )
            provider_manifest["minimum-stability"] = "dev"
            for producer, consumer in [("official", "rust"), ("rust", "official")]:
                project = root / f"providers-{producer}"
                project.mkdir()
                (project / "composer.json").write_text(json.dumps(provider_manifest))
                cache = project / "cache"
                with guard:
                    stats.clear()
                expected = run(commands[producer], project, cache)
                assert [(p["name"], p["version"]) for p in expected["packages"]] == [
                    ("bower-asset/example", "dev-main"), ("fixture/provider-app", "1.0.0")
                ]
                with guard:
                    assert stats == Counter([*provider_paths, "/providers/packages.json"])
                    before = stats.copy()
                (project / "composer.lock").unlink()
                assert run(commands[consumer], project, cache, offline=True) == expected
                with guard:
                    assert stats == before

            for path, contents in provider_paths.items():
                project = root / ("bad-provider-" + path.split("/")[-2])
                project.mkdir()
                (project / "composer.json").write_text(json.dumps(provider_manifest))
                bodies[path] = contents + b" "
                error = run(commands["rust"], project, project / "cache", error=True)
                assert "checksum mismatch" in error, error
                assert not (project / "composer.lock").exists()
                bodies[path] = contents
            print("SHA-256 provider repositories resolve transitively and share offline caches")

            local = root / "local"
            local.mkdir()
            (local / "packages.json").write_bytes(encode({"packages": {
                package["name"]: {package["version"]: package} for package in [app, core, tools]
            }}))
            manifest["repositories"][1]["url"] = local.as_uri()
            (local / "composer.json").write_text(json.dumps(manifest))
            results = [run(command, local, local / "cache", offline=True)
                       for command in commands.values()]
            assert results[0] == results[1]
            assert results[0]["packages"] == baseline["packages"]
            overridden = dict(manifest, repositories={
                "packagist.org": {"type": "composer", "url": local.as_uri()},
            })
            (local / "composer.json").write_text(json.dumps(overridden))
            results = [run(command, local, local / "cache", offline=True)
                       for command in commands.values()]
            assert results[0] == results[1]
            assert results[0]["packages"] == baseline["packages"]

            manifest["repositories"][1]["url"] = f"http://127.0.0.1:{server.server_port}/v2"
            manifest["require-dev"] = {"fixture/dev": "dev-main"}
            bodies["/v2/packages.json"] = encode({
                "metadata-url": "/metadata/%package%.json",
                "available-package-patterns": ["fixture/*"],
                "notify-batch": "/metadata/notify",
            })
            bodies["/metadata/fixture/app.json"] = encode({
                "minified": "composer/2.0",
                "packages": {"fixture/app": [
                    dict(app, version="2.0.0", require={"fixture/unneeded": "*"},
                         description="only the rejected release has this field"),
                    {"version": "1.2.0", "require": app["require"], "description": "__unset"},
                    {"version": "1.1.0"},
                ]},
            })
            bodies["/metadata/fixture/core.json"] = encode({"packages": {"fixture/core": [core]}})
            bodies["/metadata/fixture/tools.json"] = encode({"packages": {"fixture/tools": [tools]}})
            bodies["/metadata/fixture/dev~dev.json"] = encode({
                "packages": {"fixture/dev": [dict(package("dev"), version="dev-main")]},
            })
            baseline = None
            for producer, consumer in [("official", "rust"), ("rust", "official")]:
                project = root / f"v2-{producer}"
                project.mkdir()
                (project / "composer.json").write_text(json.dumps(manifest))
                cache = project / "cache"
                with guard:
                    stats.clear()
                    peak = 0
                start = time.perf_counter()
                cold = run(commands[producer], project, cache)
                cold_seconds = time.perf_counter() - start
                if baseline is None:
                    baseline = cold
                assert cold == baseline
                assert cold["packages"][0]["version"] == "1.2.0"
                assert "description" not in cold["packages"][0]
                assert cold["packages"][0]["notification-url"].endswith("/metadata/notify")
                assert cold["packages-dev"][0]["version"] == "dev-main"
                with guard:
                    assert stats["/metadata/fixture/unneeded.json"] == 0, stats
                    assert stats["/metadata/fixture/dev~dev.json"] == 1, stats
                    if producer == "rust":
                        assert peak >= 2, peak
                (project / "composer.lock").unlink()
                start = time.perf_counter()
                assert run(commands[producer], project, cache) == baseline
                print(f"v2 {producer}: cold {cold_seconds:.3f}s, revalidated {time.perf_counter() - start:.3f}s")
                with guard:
                    assert stats["304"] >= 4, stats
                    before = stats.copy()
                (project / "composer.lock").unlink()
                assert run(commands[consumer], project, cache, offline=True) == baseline
                with guard:
                    assert stats == before

            policy_root = json.loads(bodies["/v2/packages.json"])
            policy_root["security-advisories"] = {"metadata": True}
            bodies["/v2/packages.json"] = encode(policy_root)
            app_metadata = json.loads(bodies["/metadata/fixture/app.json"])
            app_metadata["security-advisories"] = [{
                "advisoryId": "PKSA-fixture-policy", "affectedVersions": ">=1.2.0,<2.0.0",
            }]
            bodies["/metadata/fixture/app.json"] = encode(app_metadata)

            for index, (config, args, desired) in enumerate([
                ({}, [], "1.1.0"),
                ({}, ["--no-blocking"], "1.2.0"),
                ({"policy": {"advisories": {"ignore-id": ["PKSA-fixture-policy"]}}}, [], "1.2.0"),
                ({"policy": {"advisories": {"ignore-id": {"PKSA-fixture-policy": {"on-block": False}}}}}, [], "1.1.0"),
            ]):
                results = []
                for label, command in commands.items():
                    project = root / f"policy-{index}-{label}"
                    project.mkdir()
                    current = dict(manifest, config={"secure-http": False, **config})
                    (project / "composer.json").write_text(json.dumps(current))
                    lock = run(command, project, project / "cache", extra=args)
                    assert lock["packages"][0]["version"] == desired, lock
                    results.append(lock)
                    if index == 0:
                        before = (project / "composer.lock").read_bytes()
                        current["require"] = {"fixture/app": "1.2.0"}
                        (project / "composer.json").write_text(json.dumps(current))
                        failure = run(command, project, project / "cache", error=True)
                        assert "PKSA-fixture-policy" in failure, failure
                        assert (project / "composer.lock").read_bytes() == before
                assert results[0] == results[1]
            cross_repo = dict(manifest, repositories=[
                {"packagist.org": False},
                {"type": "package", "package": [
                    dict(app, version="1.2.0"), dict(app, version="1.1.0")]},
                manifest["repositories"][1],
            ])
            verified = []
            for label, command in commands.items():
                project = root / f"policy-cross-{label}"
                project.mkdir()
                (project / "composer.json").write_text(json.dumps(cross_repo))
                cache = project / "cache"
                lock = run(command, project, cache)
                assert lock["packages"][0]["version"] == "1.1.0"
                verified.append(lock)
                if label == "rust":
                    before = (project / "composer.lock").read_bytes()
                    [advisory_index] = cache.rglob("provider-fixture~app.json")
                    advisory_index.unlink()
                    failure = run(command, project, cache, offline=True, error=True)
                    assert "Network disabled, request canceled:" in failure
                    assert (project / "composer.lock").read_bytes() == before
            assert verified[0] == verified[1]
            app_versions = [dict(app, version=version) for version in ("1.2.0", "1.1.0")]
            bodies["/api-only/packages.json"] = encode({
                "metadata-url": "/api-packages/%package%.json",
                "security-advisories": {"api-url": "/advisories"},
                "packages": {"fixture/app": app_versions, "fixture/core": [core],
                             "fixture/tools": [tools]},
            })
            bodies["/api-fallback/packages.json"] = encode({
                "metadata-url": "/api-packages/%package%.json",
                "available-package-patterns": ["fixture/*"],
                "security-advisories": {"metadata": True, "api-url": "/advisories"},
            })
            for name, versions in [("app", app_versions), ("core", [core]), ("tools", [tools])]:
                data = {"packages": {f"fixture/{name}": versions}}
                if name == "core":
                    data["security-advisories"] = []
                bodies[f"/api-packages/fixture/{name}.json"] = encode(data)
            for route, expected_batch in [
                ("api-only", {"fixture/app", "fixture/core", "fixture/tools"}),
                ("api-fallback", {"fixture/app", "fixture/tools"}),
            ]:
                config = dict(manifest, repositories=[
                    {"packagist.org": False}, {"type": "composer",
                        "url": f"http://127.0.0.1:{server.server_port}/{route}"}])
                del config["require-dev"]
                results = []
                for label, command in commands.items():
                    project = root / f"{route}-{label}"
                    project.mkdir()
                    cache = project / "cache"
                    (project / "composer.json").write_text(json.dumps(config))
                    with guard:
                        post_batches.clear()
                    lock = run(command, project, cache)
                    assert lock["packages"][0]["version"] == "1.1.0", (label, route, post_batches, lock)
                    assert post_batches == [expected_batch], post_batches
                    results.append(lock)
                    with guard:
                        post_batches.clear()
                    without_policy = run(command, project, cache, extra=["--no-blocking"])
                    assert without_policy["packages"][0]["version"] == "1.2.0"
                    assert not post_batches
                assert results[0] == results[1]

            # v1 indexes do not advertise v2 advisory capabilities.
            legacy = json.loads(bodies["/api-only/packages.json"])
            del legacy["metadata-url"]
            bodies["/legacy-policy/packages.json"] = encode(legacy)
            for label, command in commands.items():
                project = root / f"legacy-policy-{label}"
                project.mkdir()
                config = dict(manifest, repositories=[
                    {"packagist.org": False}, {"type": "composer",
                        "url": f"http://127.0.0.1:{server.server_port}/legacy-policy"}])
                del config["require-dev"]
                (project / "composer.json").write_text(json.dumps(config))
                with guard:
                    post_batches.clear()
                lock = run(command, project, project / "cache")
                assert lock["packages"][0]["version"] == "1.2.0"
                assert not post_batches

            many = [package(f"batch-{i:03d}") for i in range(501)]
            bodies["/batch/packages.json"] = encode({
                "metadata-url": "/batch-packages/%package%.json",
                "security-advisories": {"api-url": "/advisories"},
                "packages": {package["name"]: [package] for package in many},
            })
            batch_results = []
            for label, command in commands.items():
                project = root / f"batch-{label}"
                project.mkdir()
                config = dict(manifest, require={package["name"]: "*" for package in many},
                              repositories=[{"packagist.org": False}, {"type": "composer",
                                  "url": f"http://127.0.0.1:{server.server_port}/batch"}])
                del config["require-dev"]
                (project / "composer.json").write_text(json.dumps(config))
                with guard:
                    post_batches.clear()
                start = time.perf_counter()
                lock = run(command, project, project / "cache")
                print(f"advisory batches {label}: {time.perf_counter() - start:.3f}s", flush=True)
                batch_results.append(lock)
                assert len(lock["packages"]) == len(many)
                assert sorted(map(len, post_batches)) == [1, 500], post_batches
                assert set.union(*post_batches) == set(config["require"])

            assert batch_results[0] == batch_results[1]
            post_error = True
            for label, command in commands.items():
                project = root / f"api-only-{label}"
                path = project / "composer.json"
                config = json.loads(path.read_bytes())
                config["config"]["policy"] = {"ignore-unreachable": False}
                path.write_text(json.dumps(config))
                before = (project / "composer.lock").read_bytes()
                assert "503" in run(command, project, project / "cache", error=True)
                assert (project / "composer.lock").read_bytes() == before
                del config["config"]["policy"]
                path.write_text(json.dumps(config))
                lock = run(command, project, project / "cache")
                assert lock["packages"][0]["version"] == "1.2.0"
            print("Advisory API fallback, batched requests and unreachable policy matched")
            bodies["/filters/packages.json"] = encode({
                "metadata-url": "/filter-packages/%package%.json",
                "filter": {"metadata": True, "lists": {
                    "malware": {"enabled": True}, "company-list": {"enabled": True},
                    "ignored-list": {"enabled": False},
                }},
            })
            for name, versions in [("app", app_versions), ("core", [core]), ("tools", [tools])]:
                data = {"packages": {f"fixture/{name}": versions}}
                if name == "app":
                    data["filter"] = {
                        "malware": [{"id": "fixture-malware", "constraint": "1.2.0"}],
                        "company-list": [{"id": "fixture-list", "constraint": "1.2.0"}],
                        "ignored-list": [{"id": "fixture-ignored", "constraint": "*"}],
                    }
                bodies[f"/filter-packages/fixture/{name}.json"] = encode(data)
            for index, (policy, selected_filter, expected) in enumerate([
                ({}, True, "1.1.0"),
                ({}, False, "1.2.0"),
                ({"company-list": True}, {"malware": False}, "1.1.0"),
                ({"malware": False, "company-list": {"block": False}}, True, "1.2.0"),
                ({"malware": False, "company-list": {"block-scope": "install"}}, True, "1.2.0"),
            ]):
                locked = []
                for label, command in commands.items():
                    project = root / f"filters-{index}-{label}"
                    project.mkdir()
                    cache = project / "cache"
                    current = dict(manifest, config={"secure-http": False, "policy": policy},
                                   repositories=[{"packagist.org": False}, {
                                       "type": "composer",
                                       "url": f"http://127.0.0.1:{server.server_port}/filters",
                                       "filter": selected_filter,
                                   }])
                    del current["require-dev"]
                    (project / "composer.json").write_text(json.dumps(current))
                    lock = run(command, project, cache)
                    assert lock["packages"][0]["version"] == expected, (label, index, lock)
                    if index == 4:
                        lock = run(command, project, cache)
                        assert lock["packages"][0]["version"] == "1.1.0"
                    locked.append(lock)
                    if index == 0:
                        unsafe = run(command, project, cache, extra=["--no-blocking"])
                        assert unsafe["packages"][0]["version"] == "1.2.0"
                        before = (project / "composer.lock").read_bytes()
                        run(command, project, cache, error=True, extra=["fixture/core"])
                        assert (project / "composer.lock").read_bytes() == before
                assert locked[0] == locked[1]
            advisory = {
                "advisoryId": "PKSA-fixture-audit",
                "affectedVersions": ">=1.2.0,<2.0.0",
                "title": "Fixture advisory",
                "reportedAt": "2026-01-01T12:00:00Z",
                "cve": "CVE-2026-1234",
                "link": "https://example.test/advisory",
                "severity": "high",
                "sources": [{"name": "fixture", "remoteId": "FIXTURE-123"}],
            }
            post_error = False
            verify_install_audit(root, commands, address, bodies, encode, post_batches, stats)
            verify_audit(root, commands, address, bodies, encode, advisory, stats)
            verify_cooldown_block(root, commands, address, bodies, encode)
            verify_resolver_filters(root, commands, address, bodies, encode, stats)
            verify_locked_filters(root, commands, address, bodies, encode, stats)
            verify_custom_sources(root, commands)

            print("Repository filter metadata, list opt-outs, scopes and locked versions matched")
            print("Default advisory blocking, overrides and unsatisfiable lock preservation matched")
            print("v2 metadata, minified deltas, dev snapshots and offline cache handoff matched")
        finally:
            server.shutdown()
            thread.join()
    print("HTTP shards, concurrency, 304, bidirectional offline cache, checksums and file repository matched")


def verify_install_audit(root, commands, address, bodies, encode, post_batches, stats):
    base = address.removesuffix("/repo")
    index_url = "/install-audit/packages.json"
    bodies[index_url] = encode({
        "metadata-url": "/install-audit/%package%.json",
        "security-advisories": {"metadata": False, "api-url": "/advisories"},
    })
    app = {"name": "fixture/app", "version": "1.2.0", "type": "metapackage"}
    tools = {"name": "fixture/tools", "version": "1.0.0", "type": "metapackage", "abandoned": True}
    manifest = {
        "name": "fixture/install-audit", "version": "1.0.0",
        "require": {"fixture/app": "1.2.0"}, "require-dev": {"fixture/tools": "1.0.0"},
        "config": {"secure-http": False, "policy": {
            "advisories": {"block": False}, "malware": False, "abandoned": {"audit": "fail"},
        }},
        "repositories": [{"packagist.org": False},
                         {"type": "package", "package": [app, tools]},
                         {"type": "composer", "url": base + "/install-audit"}],
        "scripts": {"post-install-cmd": "@php audit-hook.php"},
    }
    flags = ["--no-plugins", "--no-ansi", "--no-interaction", "--no-progress"]
    reports = []
    for label, command in commands.items():
        project = root / f"install-audit-{label}"
        project.mkdir()
        (project / "composer.json").write_text(json.dumps(manifest))
        (project / "audit-hook.php").write_text("<?php echo 'post-install hook ran', PHP_EOL;")
        env = {key: value for key, value in os.environ.items() if not key.startswith("COMPOSER")}
        env.update(COMPOSER_HOME=str(project / "home"), COMPOSER_CACHE_DIR=str(project / "cache"))

        def execute(*args, expected=0, scripts=False, **overrides):
            result = subprocess.run([*command, *args, *flags, *([] if scripts else ["--no-scripts"])],
                                    cwd=project, env=env | overrides, capture_output=True,
                                    text=True, timeout=30)
            assert result.returncode == expected, (args, result.stdout, result.stderr)
            return result

        execute("update", "--no-install", "--no-audit")
        original = (project / "composer.lock").read_bytes()
        before = len(post_batches)
        invalid = execute("install", "--audit-format=unknown", expected=1)
        assert "--audit-format must be one of table, plain, json, summary." in invalid.stderr
        for option in ("--dry-run", "--download-only"):
            result = execute("install", "--audit", "--audit-format=json", option)
            assert not result.stdout and "No installed packages - skipping audit." in result.stderr
            assert not (project / "vendor/composer/installed.json").exists()
        assert len(post_batches) == before

        result = execute("install", "--audit-format", "json", "--no-dev")
        assert not result.stdout and len(post_batches) == before
        result = execute("install", "--audit", "--audit-format", "json", expected=5, scripts=True,
                         COMPOSER_NO_DEV="1", COMPOSER_NO_AUDIT="1")
        hook, payload = result.stdout.split("\n", 1)
        assert hook == "post-install hook ran"
        installed = json.loads(payload)
        assert list(installed["advisories"]) == ["fixture/app"] and installed["abandoned"] == []
        assert [item["name"] for item in json.loads(
            (project / "vendor/composer/installed.json").read_bytes())["packages"]] == ["fixture/app"]
        index_requests, advisory_requests = stats[index_url], len(post_batches)
        summary = execute("install", "--audit", "--no-dev", expected=5).stdout
        assert "Found 1 security vulnerability advisory affecting 1 package." in summary
        assert stats[index_url] == index_requests and len(post_batches) == advisory_requests + 1
        [cached_index] = (project / "cache").rglob("packages.json")
        expired = time.time() - 601
        os.utime(cached_index, (expired, expired))
        assert execute("install", "--audit", "--no-dev", expected=5).stdout == summary
        assert stats[index_url] == index_requests + 1 and len(post_batches) == advisory_requests + 2
        path = project / "composer.json"
        ignored = json.loads(path.read_bytes())
        ignored["config"]["policy"]["advisories"]["ignore-id"] = ["PKSA-fixture-audit"]
        path.write_text(json.dumps(ignored))
        clean = json.loads(execute("install", "--audit", "--no-dev", "--audit-format=json", "--no-cache").stdout)
        assert stats[index_url] == index_requests + 2
        assert clean["advisories"] == [] and "fixture/app" in clean["ignored-advisories"]
        path.write_text(json.dumps(manifest))
        result = execute("install", "--audit", "--dry-run", "--audit-format=json", expected=5)
        assert json.loads(result.stdout) == installed
        result = execute("install", "--audit", "--download-only", "--audit-format=json", expected=5)
        assert json.loads(result.stdout) == installed
        offline = execute("install", "--audit", "--no-dev", "--no-cache",
                          COMPOSER_DISABLE_NETWORK="1")
        assert "Failed to audit installed packages." in offline.stderr
        assert (project / "composer.lock").read_bytes() == original

        locked = json.loads(execute("update", "--no-install", "--no-dev", "--audit-format=json").stdout)
        assert locked["advisories"] == installed["advisories"]
        assert locked["abandoned"] == {"fixture/tools": None}
        updated = json.loads(execute("update", "--no-dev", "--audit-format=json").stdout)
        assert updated == installed
        before = len(post_batches)
        for args, overrides in [
            (["--no-audit"], {}), ([], {"COMPOSER_NO_AUDIT": "1"}),
        ]:
            result = execute("update", "--no-install", "--audit-format=json", *args, **overrides)
            assert not result.stdout and len(post_batches) == before
        reports.append((installed, locked, summary))
    assert reports[0] == reports[1], reports
    print("Installer audit lifecycle, scopes, exit codes, skipped downloads and offline failures matched")


def verify_audit(root, commands, address, bodies, encode, advisory, stats):
    url = address.removesuffix("/repo") + "/audit"
    bodies["/audit/packages.json"] = encode({
        "metadata-url": "/audit-metadata/%package%.json",
        "security-advisories": {"metadata": True, "api-url": "/advisories"},
    })
    manifest = {
        "name": "fixture/audit",
        "require": {"fixture/app": "*"},
        "require-dev": {"fixture/tools": "*"},
        "config": {"secure-http": False, "policy": {"abandoned": {"audit": "fail"}}},
        "repositories": [{"packagist.org": False}, {"type": "composer", "url": url}],
    }
    app = {"name": "fixture/app", "version": "1.2.0", "type": "metapackage"}
    tools = {"name": "fixture/tools", "version": "1.0.0", "type": "metapackage", "abandoned": True}
    locked = {"packages": [app], "packages-dev": [tools]}
    fixture = root / "audit-project"
    fixture.mkdir()
    (fixture / "composer.json").write_text(json.dumps(manifest))
    (fixture / "composer.lock").write_text(json.dumps(locked))
    installed = fixture / "vendor" / "composer"
    installed.mkdir(parents=True)
    (installed / "installed.json").write_text(json.dumps({
        "packages": [app, tools], "dev": True, "dev-package-names": ["fixture/tools"],
    }))
    flags = ["--no-plugins", "--no-ansi", "--no-interaction"]
    env = {key: value for key, value in os.environ.items() if not key.startswith("COMPOSER")}
    env["COMPOSER_HOME"] = str(fixture / "home")

    def audit(command, args, status):
        result = subprocess.run([*command, "audit", *args, *flags], env=env, cwd=fixture,
                                capture_output=True, text=True, timeout=30)
        assert result.returncode == status, (command, args, result.stdout, result.stderr)
        if "--format=json" in args:
            assert result.stdout, (command, args, result.stderr)
        return result.stdout

    expected_record = {**advisory, "reportedAt": "2026-01-01T12:00:00+00:00", "packageName": "fixture/app"}
    for args, status, dev in [
        (["--locked"], 1, True),
        (["--locked", "--no-dev", "--direct"], 1, False),
        ([], 1, True),
        (["--no-dev"], 1, False),
    ]:
        output = [json.loads(audit(cmd, [*args, "--format=json"], status)) for cmd in commands.values()]
        assert output[0] == output[1], output
        assert output[0]["advisories"] == {"fixture/app": [expected_record]}
        assert output[0]["abandoned"] == ({"fixture/tools": None} if dev else [])
    results = [json.loads(audit(cmd, ["--locked", "--ignore-severity=high", "--abandoned=report", "--format=json"], 0))
               for cmd in commands.values()]
    assert results[0] == results[1], results
    assert results[0]["advisories"] == []
    assert results[0]["ignored-advisories"]["fixture/app"][0]["ignoreReason"] == "high severity is ignored"
    plain = [audit(cmd, ["--locked", "--format=plain"], 1) for cmd in commands.values()]
    assert plain[0] == plain[1], plain
    print("Audit lock and installed scopes, severity, abandoned reporting and advisory data matched")

    bodies["/audit/packages.json"] = encode({
        "metadata-url": "/audit-metadata/%package%.json",
        "filter": {"metadata": True, "lists": {
            "malware": {"enabled": True}, "company-list": {"enabled": True},
        }},
    })
    finding = {"constraint": "1.2.0", "id": "case-1", "reason": "Fixture finding",
               "source": "fixture", "url": "https://example.test/filter"}
    bodies["/audit-metadata/fixture/app.json"] = encode({
        "packages": {"fixture/app": [app]},
        "filter": {"malware": [finding], "company-list": [{"constraint": ">=1"}]},
    })
    for policy, repository_filter, expected_lists, status in [
        ({}, True, {"malware"}, 1),
        ({"malware": {"audit": "report", "block": False}}, True, {"malware"}, 0),
        ({"malware": {"ignore-source": ["fixture"]}, "company-list": True}, True, {"company-list"}, 1),
        ({"company-list": True}, {"malware": False}, {"company-list"}, 1),
        ({"malware": {"ignore": {"fixture/*": {"constraint": "^1"}}}}, True, set(), 0),
        ({"malware": {"ignore": {"fixture/*": {"constraint": "^1", "on-audit": False}}}},
         True, {"malware"}, 1),
        ({"malware": {"audit": "ignore"}}, True, set(), 0),
        ({}, False, set(), 0),
    ]:
        manifest["config"]["policy"] = policy
        manifest["repositories"][1]["filter"] = repository_filter
        (fixture / "composer.json").write_text(json.dumps(manifest))
        for output_format in ["json", "plain", "summary", "table"]:
            output = [audit(cmd, ["--locked", "--no-dev", "--no-cache", f"--format={output_format}"], status)
                      for cmd in commands.values()]
            if output_format == "json":
                official, rust = map(json.loads, output)
                assert official == rust, output
                records = official["filter"]["fixture/app"] if official["filter"] else []
                assert {record["listName"] for record in records} == expected_lists, output
            else:
                assert output[0] == output[1], output
    print("Audit dependency filter metadata, report modes and ignore rules matched")

    summary = "/audit-filter-summary.json"
    api = "/audit-filter-api"
    app_details = "/audit-metadata/fixture/app.json"
    tools_details = "/audit-metadata/fixture/tools.json"
    bodies[summary] = encode({"filter": {"malware": {"Fixture/App": "^1", "fixture/tools": "^2"}}})
    bodies[tools_details] = encode({"packages": {"fixture/tools": [tools]}, "security-advisories": []})
    app_payload = json.loads(bodies[app_details])
    app_payload["security-advisories"] = []
    bodies[app_details] = encode(app_payload)
    bodies[api] = encode({"filter": {"malware": [
        {**finding, "package": "fixture/app"},
        {**finding, "package": "fixture/other"},
        {**finding, "package": "fixture/tools"},
    ]}})
    manifest["config"]["policy"] = {"abandoned": {"audit": "ignore"}}
    manifest["repositories"][1]["filter"] = True
    (fixture / "composer.json").write_text(json.dumps(manifest))
    outputs = []
    for label, command in commands.items():
        env["COMPOSER_CACHE_DIR"] = str(fixture / f"cache-{label}")
        metadata = {
            "metadata-url": "/audit-metadata/%package%.json",
            "filter": {"metadata": True, "lists": {"malware": {"enabled": True}}, "summary-url": summary},
        }
        bodies["/audit/packages.json"] = encode(metadata)
        args = ["--locked", "--format=json"]
        before = stats.copy()
        from_summary = json.loads(audit(command, args, 1))
        assert stats[summary] == before[summary] + 1
        assert stats[app_details] == before[app_details] + 1
        assert stats[tools_details] == before[tools_details]
        assert json.loads(audit(command, args, 1)) == from_summary
        assert stats[summary] == before[summary] + 2 and stats["304"] > before["304"]

        metadata["filter"]["api-url"] = api
        bodies["/audit/packages.json"] = encode(metadata)
        before = stats.copy()
        from_api = json.loads(audit(command, [*args, "--no-cache"], 1))
        assert from_api == from_summary
        assert stats[api] == before[api] + 1
        for endpoint in [summary, app_details, tools_details]:
            assert stats[endpoint] == before[endpoint], (endpoint, stats, before)
        assert set(from_api["filter"]) == {"fixture/app"}
        outputs.append(from_api)

        metadata["security-advisories"] = {"metadata": True}
        metadata["available-packages"] = ["fixture/app", "fixture/tools"]
        bodies["/audit/packages.json"] = encode(metadata)
        before = stats.copy()
        assert json.loads(audit(command, [*args, "--no-cache"], 1)) == from_summary
        assert stats[api] == before[api] and stats[summary] == before[summary]
        detail_requests = 2 if label == "official" else 1
        for endpoint in [app_details, tools_details]:
            assert stats[endpoint] - before[endpoint] == detail_requests, (label, endpoint, stats, before)
    assert outputs[0] == outputs[1], outputs

    metadata["security-advisories"]["api-url"] = "/advisories"
    bodies["/audit/packages.json"] = encode(metadata)
    del bodies[api]
    for command in commands.values():
        result = json.loads(audit(command, ["--locked", "--no-cache", "--ignore-unreachable", "--format=json"], 1))
        assert result["advisories"] == {"fixture/app": [expected_record]}, result
        assert len(result["unreachable-repositories"]) == 1 and result["filter"] == [], result
    print("Audit filter summary pruning, cache revalidation and JSON API precedence matched")

    manifest["repositories"] = [{"packagist.org": False}]
    published = datetime.now(timezone(timedelta(hours=5, minutes=30))).replace(microsecond=0)
    published -= timedelta(hours=2, minutes=30)
    fresh_epoch = int(published.timestamp())
    old_epoch = fresh_epoch - 30 * 24 * 3600
    locked["packages"] = [
        {**app, "published-time": published.isoformat(), "time": old_epoch},
        {**app, "name": "fixture/old", "published-time": old_epoch, "time": fresh_epoch},
        {**app, "name": "fixture/fallback", "published-time": "not a date", "time": fresh_epoch},
        {**app, "name": "fixture/branch", "version": "dev-main", "time": fresh_epoch},
        {**app, "name": "fixture/ignored", "time": fresh_epoch},
        {**app, "name": "fixture/unknown-time"},
    ]
    locked["packages-dev"] = [{**app, "name": "fixture/testing", "time": fresh_epoch}]
    (fixture / "composer.lock").write_text(json.dumps(locked))
    manifest["require"] = {package["name"]: "*" for package in locked["packages"]}
    manifest["require-dev"] = {"fixture/testing": "*"}
    for mode, period, override, no_dev, status in [
        ("fail", "3 days", None, True, 1),
        ("report", 1, "72 hours", False, 0),
        ("fail", "3 days", "0", True, 0),
        ("ignore", "3 days", None, True, 0),
    ]:
        if override is not None:
            env["COMPOSER_POLICY_COOLDOWN_PERIOD"] = override
        else:
            env.pop("COMPOSER_POLICY_COOLDOWN_PERIOD", None)
        manifest["config"]["policy"] = {"cooldown": {
            "period": period, "audit": mode,
            "ignore": {"fixture/ign*": [
                {"constraint": "^2"}, {"constraint": "^1", "on-block": False},
            ]},
        }}
        (fixture / "composer.json").write_text(json.dumps(manifest))
        args = ["--locked"] + (["--no-dev"] if no_dev else [])
        for output_format in ["json", "plain", "summary", "table"]:
            output = [audit(cmd, [*args, f"--format={output_format}"], status) for cmd in commands.values()]
            if output_format == "json":
                official, rust = map(json.loads, output)
                assert official == rust, output
                if mode == "ignore" or override == "0":
                    assert official["cooldown"] == []
                else:
                    findings = official["cooldown"]
                    names = {"fixture/app", "fixture/fallback"}
                    if not no_dev:
                        names.add("fixture/testing")
                    assert findings.keys() == names, findings
                    assert findings["fixture/app"] == {
                        "prettyVersion": "1.2.0", "releaseDate": published.isoformat(),
                        "availableIn": "2 days 21 hours", "source": "published-time",
                    }
                    assert findings["fixture/fallback"]["source"] == "time"
            else:
                assert output[0] == output[1], output
    print("Audit cooldown modes, publication-time precedence, environment override and ignore rules matched")


def verify_cooldown_block(root, commands, address, bodies, encode):
    now = datetime.now(timezone.utc).replace(microsecond=0)
    old = (now - timedelta(days=30)).isoformat()
    recent = (now - timedelta(days=1)).isoformat()
    url = address.removesuffix("/repo") + "/cooldown"
    bodies["/cooldown/packages.json"] = encode({
        "metadata-url": "/cooldown-packages/%package%.json",
    })
    for name in ["parent", "child", "other", "missing", "unrelated"]:
        full_name = f"fixture/{name}"
        releases = []
        for version, publication in [("1.0.0", old), ("2.0.0", recent)]:
            package = {"name": full_name, "version": version, "type": "metapackage", "time": publication}
            if name not in {"missing", "unrelated"}:
                package.update({"published-time": publication, "time": old})
            if name == "parent":
                package["require"] = {"fixture/child": f"^{version[0]}"}
            releases.append(package)
        bodies[f"/cooldown-packages/{full_name}.json"] = encode({"packages": {full_name: releases}})
    manifest = {
        "name": "fixture/cooldown", "require": {"fixture/parent": "*", "fixture/other": "*"},
        "config": {"secure-http": False, "policy": {"cooldown": {"period": "2 days"}}},
        "repositories": [{"packagist.org": False}, {"type": "composer", "url": url}],
    }
    states = {}
    neutral = {key: value for key, value in os.environ.items() if not key.startswith("COMPOSER")}
    for label, command in commands.items():
        project = root / f"cooldown-{label}"
        project.mkdir()
        config = project / "composer.json"
        lock = project / "composer.lock"
        current = json.loads(json.dumps(manifest))
        env = {**neutral, "COMPOSER_HOME": str(project / "home")}

        def execute(action, *args, status=0, extra_env=None, message=None):
            result = subprocess.run(
                [*command, action, *args, "--no-interaction", "--no-ansi", "--no-plugins", "--no-scripts"],
                cwd=project, env=env | (extra_env or {}), text=True, capture_output=True, timeout=30,
            )
            assert result.returncode == status, (label, args, result.stdout, result.stderr)
            if message:
                assert message in result.stderr, result.stderr

        def update(*args, **options):
            execute("update", "--no-install", "--no-audit", *args, **options)

        def check(parent, child, other):
            data = json.loads(lock.read_bytes())
            versions = {item["name"]: item["version"] for item in data["packages"]}
            assert versions == {"fixture/parent": parent, "fixture/child": child, "fixture/other": other}, versions
            return data

        config.write_text(json.dumps(current))
        update("--no-cooldown")
        check("2.0.0", "2.0.0", "2.0.0")
        execute("install")
        check("2.0.0", "2.0.0", "2.0.0")
        update("--lock")
        check("2.0.0", "2.0.0", "2.0.0")
        update("fixture/parent", "-W")
        check("1.0.0", "1.0.0", "2.0.0")
        update()
        states[label] = check("1.0.0", "1.0.0", "1.0.0")
        previous = lock.read_bytes()
        update("--with", "fixture/parent:^2", status=2, message="cooldown")
        assert lock.read_bytes() == previous
        update(extra_env={"COMPOSER_POLICY_COOLDOWN_BLOCK": "0"})
        check("2.0.0", "2.0.0", "2.0.0")
        update(extra_env={"COMPOSER_POLICY_COOLDOWN_PERIOD": "0"})
        check("2.0.0", "2.0.0", "2.0.0")
        current["config"]["policy"]["cooldown"]["ignore"] = {
            "fixture/other": {"constraint": "^2", "on-audit": False},
        }
        config.write_text(json.dumps(current))
        update()
        check("1.0.0", "1.0.0", "2.0.0")

        current["require"] = {"fixture/missing": "*"}
        config.write_text(json.dumps(current))
        previous = lock.read_bytes()
        update(status=1, message="has no published-time")
        assert lock.read_bytes() == previous
        current["repositories"][1]["require-published-time"] = False
        config.write_text(json.dumps(current))
        update()
        assert json.loads(lock.read_bytes())["packages"][0]["version"] == "1.0.0"

        current["require"] = {"fixture/parent": "*", "fixture/other": "*"}
        config.write_text(json.dumps(current))
        lock.unlink()
        execute("install")
        check("1.0.0", "1.0.0", "2.0.0")
        current["require"] = {}
        config.write_text(json.dumps(current))
        execute("require", "--no-update", "fixture/parent")
        assert json.loads(config.read_bytes())["require"] == {"fixture/parent": "^1.0"}
    assert states["official"] == states["rust"], states
    print("Cooldown selection, pins, refresh, bypasses, publication requirements and rollback matched")


def verify_resolver_filters(root, commands, address, bodies, encode, stats):
    summary = "/update-filter-summary.json"
    api = "/update-filter-api"
    details = "/update-filter-packages/fixture/app.json"
    tools_details = "/update-filter-packages/fixture/tools.json"
    index = "/update-filter/packages.json"
    finding = {"id": "PKG-fixture-block", "constraint": "1.2.0"}
    bodies[summary] = encode({"filter": {
        "malware": {"fixture/app": "1.2.0", "fixture/tools": "^2"},
    }})
    bodies[details] = encode({"filter": {"malware": [finding]}})
    bodies[tools_details] = encode({"packages": {"fixture/tools": []}})
    url = address.removesuffix("/repo") + "/update-filter"
    repository = {"type": "composer", "url": url}
    versions = [
        {"name": name, "version": version, "type": "metapackage"}
        for name, version in [("fixture/app", "1.1.0"), ("fixture/app", "1.2.0"), ("fixture/tools", "1.0.0")]
    ]
    manifest = {
        "name": "fixture/resolve-filters",
        "require": {"fixture/app": "*", "fixture/tools": "^1"},
        "config": {"secure-http": False, "policy": {"ignore-unreachable": False}},
        "repositories": [{"packagist.org": False}, {"type": "package", "package": versions}, repository],
    }
    baseline = None
    for mode in ["summary", "api"]:
        metadata = {
            "metadata-url": "/update-filter-packages/%package%.json",
            "filter": {"metadata": True, "lists": {"malware": {"enabled": True}}, "summary-url": summary},
        }
        if mode == "api":
            metadata["filter"]["api-url"] = api
        bodies[index] = encode(metadata)
        for label, command in commands.items():
            bodies[api] = encode({"filter": {"malware": [{**finding, "package": "fixture/app"}]}})
            project = root / f"resolve-filter-{mode}-{label}"
            project.mkdir()
            cache = project / "cache"
            path = project / "composer.json"
            path.write_text(json.dumps(manifest))
            before = stats.copy()
            lock = run(command, project, cache)
            assert lock["packages"][0]["version"] == "1.1.0", (mode, label, lock)
            if baseline is None:
                baseline = lock
            assert baseline == lock
            assert stats[tools_details] == before[tools_details]
            assert stats[api] - before[api] == (mode == "api"), (label, mode, stats, before)
            assert stats[summary] - before[summary] == (mode == "summary"), (label, mode, stats, before)
            assert stats[details] - before[details] == (mode == "summary"), (label, mode, stats, before)

            previous = (project / "composer.lock").read_bytes()
            run(command, project, cache, error=True, extra=["--with", "fixture/app:1.2.0"])
            assert (project / "composer.lock").read_bytes() == previous
            before = stats.copy()
            assert run(command, project, cache, extra=["--no-blocking"])["packages"][0]["version"] == "1.2.0"
            assert all(stats[key] == before[key] for key in [summary, api, details, tools_details])
            if mode == "api":
                del bodies[api]
                previous = (project / "composer.lock").read_bytes()
                run(command, project, cache, error=True)
                assert (project / "composer.lock").read_bytes() == previous
                scoped = {**manifest, "config": {
                    "secure-http": False, "policy": {"ignore-unreachable": ["update"]},
                }}
                path.write_text(json.dumps(scoped))
                run(command, project, cache, error=True)
                assert (project / "composer.lock").read_bytes() == previous
                relaxed = {**manifest, "config": {"secure-http": False}}
                path.write_text(json.dumps(relaxed))
                assert run(command, project, cache)["packages"][0]["version"] == "1.2.0"

    bodies[details] = encode({
        "packages": {"fixture/app": [package for package in versions if package["name"] == "fixture/app"]},
        "filter": {"malware": [finding]},
    })
    bodies[tools_details] = encode({"packages": {"fixture/tools": [versions[-1]]}})
    direct = {**manifest, "repositories": [{"packagist.org": False}, repository]}
    locks = []
    for label, command in commands.items():
        project = root / f"resolve-filter-metadata-{label}"
        project.mkdir()
        (project / "composer.json").write_text(json.dumps(direct))
        before = stats.copy()
        lock = run(command, project, project / "cache")
        assert lock["packages"][0]["version"] == "1.1.0", (label, lock)
        assert all(stats[key] == before[key] for key in [summary, api]), (label, stats, before)
        for endpoint in [details, tools_details]:
            assert stats[endpoint] == before[endpoint] + 1
        locks.append(lock)
    assert locks[0] == locks[1], locks
    print("Resolver filter summary and API selection, request counts, policy bypass and rollback matched")


def verify_locked_filters(root, commands, address, bodies, encode, stats):
    summary = "/locked-filter-summary.json"
    index = "/locked-filter/packages.json"
    url = address.removesuffix("/repo") + "/locked-filter"
    app_name, tools_name = "fixture/app", "fixture/tools"
    finding = {"id": "PKG-fixture-locked", "constraint": "^1"}
    records = {app_name: f"/locked-filter-packages/{app_name}.json",
               tools_name: f"/locked-filter-packages/{tools_name}.json"}
    manifest = {
        "name": "fixture/locked-filters",
        "require": {app_name: "^1"},
        "require-dev": {tools_name: "^1"},
        "config": {"secure-http": False},
        "repositories": [{"packagist.org": False}, {
            "type": "package", "package": [
                {"name": name, "version": "1.0.0", "type": "metapackage"}
                for name in records
            ],
        }, {"type": "composer", "url": url}],
    }
    metadata = {
        "metadata-url": "/locked-filter-packages/%package%.json",
        "filter": {"metadata": True, "lists": {"malware": {"enabled": True}}, "summary-url": summary},
    }
    bodies[index] = encode(metadata)
    neutral = {key: value for key, value in os.environ.items() if not key.startswith("COMPOSER")}
    for label, command in commands.items():
        project = root / f"locked-filter-{label}"
        project.mkdir()
        config = project / "composer.json"
        config.write_text(json.dumps(manifest))
        cache = project / "cache"
        run(command, project, cache, extra=["--no-blocking"])
        before = (project / "composer.lock").read_bytes()
        env = {**neutral, "COMPOSER_HOME": str(project / "home"), "COMPOSER_CACHE_DIR": str(cache)}

        def install(*args, status=0):
            proc = subprocess.run(
                [*command, "install", "--no-scripts", "--no-plugins", "--no-interaction", "--no-ansi", *args],
                cwd=project, env=env, capture_output=True, text=True, timeout=30,
            )
            assert proc.returncode == status, (label, args, proc.stdout, proc.stderr)
            assert (project / "composer.lock").read_bytes() == before
            return proc.stderr

        for name, endpoint in records.items():
            bodies[endpoint] = encode({"filter": {"malware": [finding]} if name == app_name else {}})
        bodies[summary] = encode({"filter": {"malware": {app_name: "^1", tools_name: "^2"}}})
        old_stats = stats.copy()
        output = install("--dry-run", "--no-cache", status=2)
        assert app_name in output and "malware" in output.lower(), output
        assert not (project / "vendor").exists()
        assert stats[summary] == old_stats[summary] + 1
        assert stats[records[app_name]] == old_stats[records[app_name]] + 1
        assert stats[records[tools_name]] == old_stats[records[tools_name]]
        old_stats = stats.copy()
        install("--no-blocking")
        assert stats == old_stats
        installed = project / "vendor" / "composer" / "installed.json"
        installed_snapshot = installed.read_bytes()
        install("--no-cache", status=2)
        assert installed.read_bytes() == installed_snapshot

        bodies[summary] = encode({"filter": {"malware": {tools_name: "^1"}}})
        bodies[records[tools_name]] = encode({"filter": {"malware": [finding]}})
        old_stats = stats.copy()
        install("--no-dev", "--no-cache", "--dry-run")
        assert all(stats[endpoint] == old_stats[endpoint] for endpoint in records.values())
        assert tools_name in install("--no-cache", "--dry-run", status=2)

        metadata_only = {**metadata, "filter": {
            "metadata": True, "lists": {"malware": {"enabled": True}},
        }}
        bodies[index] = encode(metadata_only)
        old_stats = stats.copy()
        assert app_name in install("--no-cache", "--dry-run", status=2)
        assert stats[summary] == old_stats[summary]
        for endpoint in records.values():
            assert stats[endpoint] == old_stats[endpoint] + 1
        bodies[index] = encode(metadata)
    print("Locked install filters, dry-run, development scope and vendor preservation matched")


def verify_custom_sources(root, commands):
    cert = root / "filter-cert.pem"
    key = root / "filter-key.pem"
    subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes",
                    "-keyout", str(key), "-out", str(cert), "-days", "1",
                    "-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost"],
                   check=True, capture_output=True)
    seen = []
    entry = {"package": "fixture/app", "constraint": "1.2.0", "id": "custom-rule",
             "reason": "Fixture restriction"}

    class Source(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            payload = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            assert self.headers.get_content_type() == "application/json"
            assert payload == {"packages": ["pkg://composer/fixture/app"], "lists": ["company-list"]}
            seen.append(self.path)
            if self.path != "/rules":
                self.send_error(404)
                return
            data = json.dumps({"filter": [entry]}).encode()
            self.send_response(200)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

    with ThreadingHTTPServer(("127.0.0.1", 0), Source) as server:
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.load_cert_chain(cert, key)
        server.socket = tls.wrap_socket(server.socket, server_side=True)
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            origin = f"https://localhost:{server.server_port}"
            for label, command in commands.items():
                project = root / f"custom-filter-source-{label}"
                project.mkdir()
                manifest = {
                    "name": "fixture/custom-filter", "require": {"fixture/app": "*"},
                    "repositories": [{"packagist.org": False}, {"type": "package", "package": [
                        {"name": "fixture/app", "version": version, "type": "metapackage"}
                        for version in ("1.1.0", "1.2.0")
                    ]}],
                    "config": {"cafile": str(cert), "policy": {"company-list": {
                        "block-scope": "all", "sources": [{"type": "url", "url": origin + "/rules"}],
                    }}},
                }
                config = project / "composer.json"
                config.write_text(json.dumps(manifest))
                cache = project / "cache"
                start = len(seen)
                assert run(command, project, cache)["packages"][0]["version"] == "1.1.0"
                assert seen[start:] == ["/rules"]
                assert run(command, project, cache, extra=["--no-blocking"])["packages"][0]["version"] == "1.2.0"
                assert seen[start:] == ["/rules"]
                lock = (project / "composer.lock").read_bytes()
                env = {k: v for k, v in os.environ.items() if not k.startswith("COMPOSER")}
                env["COMPOSER_HOME"] = str(project / "home")

                def execute(*args, status):
                    result = subprocess.run([*command, *args, "--no-plugins", "--no-scripts", "--no-interaction"],
                                            cwd=project, env=env, capture_output=True, text=True, timeout=20)
                    assert result.returncode == status, (label, args, result.stdout, result.stderr)
                    assert (project / "composer.lock").read_bytes() == lock
                    return result

                result = execute("audit", "--locked", "--format=json", status=1)
                record, = json.loads(result.stdout)["filter"]["fixture/app"]
                assert record == {"packageName": "fixture/app", "listName": "company-list",
                                  "constraint": "1.2.0", "id": "custom-rule",
                                  "reason": "Fixture restriction", "source": None, "url": None}
                execute("install", "--dry-run", status=2)
                assert not (project / "vendor").exists()
                assert seen[start:] == ["/rules"] * 3

                policy = manifest["config"]["policy"]
                source = policy["company-list"]["sources"][0]
                source["url"] = origin + "/missing"
                policy["ignore-unreachable"] = ["audit", "install"]
                config.write_text(json.dumps(manifest))
                report = json.loads(execute("audit", "--locked", "--format=json", status=0).stdout)
                assert report["filter"] == [] and len(report["unreachable-repositories"]) == 1
                execute("install", "--dry-run", status=0)
                run(command, project, cache, error=True)
                assert (project / "composer.lock").read_bytes() == lock

                source["url"] = origin.replace("https:", "http:") + "/rules"
                config.write_text(json.dumps(manifest))
                seen_before = len(seen)
                failure = run(command, project, cache, error=True)
                assert "https://" in failure, failure
                assert len(seen) == seen_before
        finally:
            server.shutdown()
            thread.join()
    print("Custom HTTPS filter sources matched across update, locked audit and install")


def run(command, project, cache, offline=False, error=False, extra=(), parallel=None):
    env = {key: value for key, value in os.environ.items() if not key.startswith("COMPOSER")}
    env.update(COMPOSER_HOME=str(project / "home"), COMPOSER_CACHE_DIR=str(cache),
               COMPOSER_DISABLE_NETWORK="1" if offline else "0")
    if parallel is not None:
        env["COMPOSER_MAX_PARALLEL_HTTP"] = str(parallel)
    result = subprocess.run([*command, "update", "--no-install", "--no-audit",
                             "--no-scripts", "--no-plugins", "--no-interaction", *extra],
                            env=env, cwd=project, capture_output=True, text=True, timeout=30)
    if error:
        assert result.returncode != 0
        return result.stderr
    assert result.returncode == 0, (command, result.stderr)
    return json.loads((project / "composer.lock").read_bytes())


if __name__ == "__main__":
    main()
