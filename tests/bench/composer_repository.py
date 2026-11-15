#!/usr/bin/env python3
"""Compare native Composer index resolution, caching, and checksum handling."""

import argparse
from collections import Counter
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import threading
import time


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
    timestamp = "Sat, 14 Nov 2026 00:00:00 GMT"

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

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

            project = root / "bad-include"
            project.mkdir()
            (project / "composer.json").write_text(json.dumps(manifest))
            bodies["/repo/two.json"] = snapshot(package("unexpected"))
            error = run(commands["rust"], project, project / "cache", error=True)
            assert "checksum mismatch" in error
            assert not (project / "composer.lock").exists()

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

            project = root / "policy-repository"
            project.mkdir()
            (project / "composer.json").write_text(json.dumps(manifest))
            policy_root = json.loads(bodies["/v2/packages.json"])
            policy_root["security-advisories"] = {"metadata": True}
            bodies["/v2/packages.json"] = encode(policy_root)
            error = run(commands["rust"], project, project / "cache", error=True)
            assert "policy metadata is not yet supported" in error
            assert not (project / "composer.lock").exists()
            print("v2 metadata, minified deltas, dev snapshots and offline cache handoff matched")
        finally:
            server.shutdown()
            thread.join()
    print("HTTP shards, concurrency, 304, bidirectional offline cache, checksums and file repository matched")


def run(command, project, cache, offline=False, error=False):
    env = {key: value for key, value in os.environ.items() if not key.startswith("COMPOSER")}
    env.update(COMPOSER_HOME=str(project / "home"), COMPOSER_CACHE_DIR=str(cache),
               COMPOSER_DISABLE_NETWORK="1" if offline else "0")
    result = subprocess.run([*command, "update", "--no-install", "--no-audit",
                             "--no-scripts", "--no-plugins", "--no-interaction"],
                            env=env, cwd=project, capture_output=True, text=True, timeout=30)
    if error:
        assert result.returncode != 0
        return result.stderr
    assert result.returncode == 0, (command, result.stderr)
    return json.loads((project / "composer.lock").read_bytes())


if __name__ == "__main__":
    main()
