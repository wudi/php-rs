#!/usr/bin/env python3
"""Check native Composer HTTP auth, redirects, archive mirrors and search."""

import argparse
import base64
from contextlib import contextmanager
from hashlib import md5, sha1
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from io import BytesIO
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import threading
import time
from statistics import median
import zipfile

from composer_locked import vendor_snapshot


@contextmanager
def server(handle):
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            handle(self)

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as http:
        thread = threading.Thread(target=http.serve_forever)
        thread.start()
        try:
            yield f"127.0.0.1:{http.server_port}"
        finally:
            http.shutdown()
            thread.join()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("phar", type=Path)
    parser.add_argument("--php", default=shutil.which("php"))
    parser.add_argument("--php-rs", default=Path("target/release/php-rs"), type=Path)
    args = parser.parse_args()
    official = [args.php, str(args.phar.resolve(strict=True))]
    native = [str(args.php_rs.resolve(strict=True)), "composer"]
    with tempfile.TemporaryDirectory(prefix="composer-http-auth-") as temporary:
        root = Path(temporary)
        verify(root, official, native)
        verify_dist_mirrors(root, official, native)
        verify_search(root, official, native)
        verify_outdated_metadata(root, official, native)


def verify(root, official, native):
    buffer = BytesIO()
    with zipfile.ZipFile(buffer, "w") as output:
        output.writestr("package/payload.txt", "private dependency")
    archive = buffer.getvalue()
    received = []
    protected = []
    wanted = None
    package = {}
    redirect_metadata = False

    def metadata():
        return json.dumps({"packages": {package["name"]: {"1.0.0": package}}}).encode()

    def public(request):
        received.append(request.headers.get("Authorization"))
        payload = metadata() if request.path == "/public-packages.json" else archive
        request.send_response(200)
        request.send_header("Content-Length", str(len(payload)))
        request.end_headers()
        request.wfile.write(payload)

    def private(request):
        header = request.headers.get("Authorization")
        protected.append((request.path, header))
        if header != wanted:
            request.send_response(401)
            request.send_header("WWW-Authenticate", 'Basic realm="fixture"')
            request.end_headers()
        elif request.path in ("/archive.zip", "/same-origin.zip"):
            dest = "/same-origin.zip" if request.path == "/archive.zip" else f"http://{mirror}/archive.zip"
            request.send_response(302)
            request.send_header("Location", dest)
            request.end_headers()
        elif request.path == "/repo/packages.json" and redirect_metadata:
            request.send_response(302)
            request.send_header("Location", f"http://{mirror}/public-packages.json")
            request.end_headers()
        elif request.path == "/repo/packages.json":
            result = metadata()
            request.send_response(200)
            request.send_header("Content-Type", "application/json")
            request.send_header("Content-Length", str(len(result)))
            request.end_headers()
            request.wfile.write(result)
        else:
            request.send_error(404)

    with server(public) as mirror, server(private) as origin:
        package = {"name": "fixture/private", "version": "1.0.0", "type": "library",
                   "dist": {"type": "zip", "url": f"http://{origin}/archive.zip"}}

        def basic(password):
            return {"http-basic": {origin: {"username": "fixture", "password": password}}}

        def bearer(token):
            return {"bearer": {origin: token}}

        flags = ["--no-audit", "--no-plugins", "--no-scripts", "--no-interaction"]
        for mode in ("basic", "bearer"):
            redirect_metadata = mode == "bearer"
            if mode == "basic":
                wanted = "Basic " + base64.b64encode(b"fixture:environment").decode()
                wrong, project_auth, environment = basic("wrong"), basic("project"), basic("environment")
            else:
                wanted = "Bearer project"
                wrong, project_auth, environment = bearer("wrong"), bearer("project"), None
            locks = []
            for label, command in (("official", official), ("rust", native)):
                project = root / f"{mode}-{label}"
                project.mkdir()
                home = project / "home"
                home.mkdir()
                (home / "auth.json").write_text(json.dumps(wrong))
                (project / "auth.json").write_text(json.dumps(project_auth))
                manifest = {"name": "fixture/root", "require": {"fixture/private": "^1"},
                            "config": {"secure-http": False, **wrong},
                            "repositories": [{"packagist.org": False},
                                             {"type": "composer", "url": f"http://{origin}/repo"}]}
                (project / "composer.json").write_text(json.dumps(manifest))
                env = {key: value for key, value in os.environ.items() if not key.startswith("COMPOSER")}
                env["COMPOSER_HOME"] = str(home)
                if environment:
                    env["COMPOSER_AUTH"] = json.dumps(environment)
                protected.clear()
                received.clear()
                result = subprocess.run([*command, "update", *flags], cwd=project, env=env,
                                        capture_output=True, text=True, timeout=30)
                assert result.returncode == 0, (command, result.stderr)
                assert all(header == wanted for _, header in protected), protected
                assert set(path for path, _ in protected) == {
                    "/repo/packages.json", "/archive.zip", "/same-origin.zip"}
                assert received == [None] * (2 if redirect_metadata else 1), received
                lock = (project / "composer.lock").read_bytes()
                assert wanted.encode() not in lock
                locks.append(json.loads(lock))
                assert (project / "vendor/fixture/private/payload.txt").read_text() == "private dependency"
            assert locks[0] == locks[1], locks

    print("HTTP Basic and Bearer, auth precedence and cross-origin redirect isolation matched")


def verify_dist_mirrors(root, official, native):
    buffer = BytesIO()
    with zipfile.ZipFile(buffer, "w") as output:
        output.writestr("package/payload.txt", "mirrored dependency")
    archive = buffer.getvalue()
    requests = []
    preferred_available = False
    reference = "fixture-tag"
    fallback = f"/fixture/mirror/1.2.3.0/1.2.3/{md5(reference.encode()).hexdigest()}.zip"

    def respond(request):
        requests.append(request.path)
        if request.path == fallback:
            request.send_response(302)
            request.send_header("Location", "/payload.zip")
            request.end_headers()
        elif request.path == "/payload.zip" or (request.path == "/preferred.zip" and preferred_available):
            request.send_response(200)
            request.send_header("Content-Length", str(len(archive)))
            request.end_headers()
            request.wfile.write(archive)
        else:
            request.send_error(404)

    with server(respond) as authority:
        base = f"http://{authority}"
        manifest = {
            "name": "fixture/root",
            "require": {"fixture/mirror": "1.2.3"},
            "config": {"secure-http": False},
            "repositories": [{"packagist.org": False}, {"type": "package", "package": {
                "name": "fixture/mirror", "version": "1.2.3",
                "dist": {"type": "zip", "url": base + "/canonical.zip",
                         "reference": reference, "shasum": sha1(archive).hexdigest(),
                         "mirrors": [
                             {"url": base + "/older-preferred.zip", "preferred": True},
                             {"url": base + "/preferred.zip", "preferred": True},
                             {"url": base + "/canonical.zip", "preferred": False},
                             {"url": base + "/%package%/%version%/%prettyVersion%/%reference%.%type%",
                              "preferred": False},
                         ]},
            }}],
        }
        project = root / "dist-mirrors"
        project.mkdir()
        manifest_bytes = json.dumps(manifest).encode()
        (project / "composer.json").write_bytes(manifest_bytes)
        env = {key: value for key, value in os.environ.items() if not key.startswith("COMPOSER")}
        env.update(COMPOSER_HOME=str(project / "home"), COMPOSER_ROOT_VERSION="1.0.0")
        flags = ["--no-plugins", "--no-scripts", "--no-interaction"]
        subprocess.run([*official, "update", "--no-install", "--no-audit", *flags],
                       cwd=project, env=env, check=True, capture_output=True, timeout=30)
        lock_bytes = (project / "composer.lock").read_bytes()
        assert len(json.loads(lock_bytes)["packages"][0]["dist"]["mirrors"]) == 4
        expected = None

        def install(command, cache, offline, order):
            nonlocal expected
            requests.clear()
            result = subprocess.run([*command, "install", *flags], cwd=project,
                                    env=env | {"COMPOSER_CACHE_FILES_DIR": str(cache),
                                               "COMPOSER_DISABLE_NETWORK": str(int(offline))},
                                    capture_output=True, text=True, timeout=30)
            assert result.returncode == 0, (command, result.stderr)
            assert requests == order, (command, requests, order)
            snapshot = vendor_snapshot(project / "vendor", with_autoloader=True)
            if expected is None:
                expected = snapshot
            assert snapshot == expected
            assert (project / "composer.json").read_bytes() == manifest_bytes
            assert (project / "composer.lock").read_bytes() == lock_bytes
            shutil.rmtree(project / "vendor")

        for label, writer, reader in (("official", official, native), ("rust", native, official)):
            preferred_available = False
            cache = project / f"fallback-{label}"
            leading = ["/preferred.zip", "/older-preferred.zip", "/canonical.zip"]
            install(writer, cache, False, leading + [fallback, "/payload.zip"])
            assert [entry.stem for entry in cache.rglob("*.zip")] == [sha1((base + fallback).encode()).hexdigest()]
            install(reader, cache, False, leading)
            requests.clear()
            offline_miss = subprocess.run(
                [*reader, "install", *flags], cwd=project,
                env=env | {"COMPOSER_CACHE_FILES_DIR": str(cache), "COMPOSER_DISABLE_NETWORK": "1"},
                capture_output=True, text=True, timeout=30,
            )
            assert offline_miss.returncode != 0 and not requests, (reader, offline_miss, requests)
            assert (project / "composer.lock").read_bytes() == lock_bytes
            if (project / "vendor").exists():
                shutil.rmtree(project / "vendor")

            preferred_available = True
            cache = project / f"preferred-{label}"
            install(writer, cache, False, ["/preferred.zip"])
            install(reader, cache, True, [])

    print("ZIP mirror order, URL templates, redirects and two-way cache handoff matched")


def verify_search(root, official, native):
    project = root / "search"
    project.mkdir()
    requests = []
    active = peak = 0
    guard = threading.Lock()

    def endpoint(label):
        def respond(request):
            nonlocal active, peak
            token = request.headers.get("Authorization")
            path = request.path
            with guard:
                requests.append((label, path, token))
            if token != f"Bearer {label}":
                request.send_error(403)
                return
            if path == "/packages.json":
                payload = {"packages": [], "metadata-url": "/p2/%package%.json",
                           "search": "/search?q=%query%&type=%type%"}
                if label == "primary":
                    payload["list"] = "/list.json"
                else:
                    payload["available-packages"] = ["fixture/global", "tools/hidden"]
            elif path == "/list.json" and label == "primary":
                payload = {"packageNames": ["fixture/remote", "other/fixture-tools"]}
            elif path.startswith("/search?"):
                with guard:
                    active += 1
                    peak = max(peak, active)
                time.sleep(0.15)
                with guard:
                    active -= 1
                if label == "primary":
                    payload = {"results": [
                        {"name": "fixture/remote", "description": "A remote fixture", "url": "https://example.invalid/remote"},
                        {"name": "fixture/virtual", "description": "A virtual result", "virtual": True},
                    ]}
                else:
                    payload = {"results": [
                        {"name": "fixture/global", "description": "Global repository fixture", "abandoned": True},
                        {"name": "tools/hidden", "description": "Filtered out"},
                    ]}
            else:
                request.send_error(404)
                return
            body = json.dumps(payload).encode()
            request.send_response(200)
            request.send_header("Content-Length", str(len(body)))
            request.end_headers()
            request.wfile.write(body)
        return respond

    with server(endpoint("primary")) as primary, server(endpoint("secondary")) as secondary:
        static = project / "static"
        static.mkdir()
        (static / "packages.json").write_text(json.dumps({"packages": {
            "fixture/static": {"1.0.0": {
                "name": "fixture/static", "version": "1.0.0", "type": "metapackage",
                "description": "Local metadata with a long description " * 5,
            }},
        }}))
        local = project / "local"
        local.mkdir()
        (local / "composer.json").write_text(json.dumps({
            "name": "fixture/path", "version": "1.0.0", "description": "Path repository fixture",
        }))
        manifest = {
            "name": "fixture/search", "version": "1.0.0", "config": {"secure-http": False},
            "repositories": [{"type": "package", "package": [
                {"name": "fixture/inline", "version": "1.0.0", "description": "First version"},
                {"name": "fixture/inline", "version": "2.0.0", "description": "Second version"},
                {"name": "tools/old", "version": "1.0.0", "keywords": ["fixture"], "abandoned": "tools/new"},
                {"name": "fixture/meta", "version": "1.0.0", "type": "metapackage"},
            ]}, {"type": "path", "url": "local"},
                {"type": "composer", "url": static.as_uri()},
                {"type": "composer", "url": f"http://{primary}"}],
        }
        config = project / "composer.json"
        config.write_text(json.dumps(manifest))
        original = config.read_bytes()
        inventory = project / "vendor/composer/installed.json"
        inventory.parent.mkdir(parents=True)
        (project / "vendor/fixture/installed").mkdir(parents=True)
        inventory.write_text(json.dumps({"packages": [
            {"name": "fixture/installed", "version": "1.0.0", "type": "library", "description": "Local fixture"},
            {"name": "fixture/missing", "version": "1.0.0", "type": "library", "description": "Removed package"},
        ]}))
        auth = json.dumps({"bearer": {primary: "primary", secondary: "secondary"}})
        env = {key: value for key, value in os.environ.items() if not key.startswith("COMPOSER")}
        env.update(COMPOSER_AUTH=auth, COLUMNS="100", COMPOSER_MAX_PARALLEL_HTTP="4")
        modes = [
            ("fixture", "C++*", "--type=library", "--format=json"),
            ("fixture", "--format=text"),
            ("fixture", "--only-name", "--format=json"),
            ("fixture", "--only-vendor", "--format=json"),
            ("fixture", "--only-name", "--format=json"),
        ]
        reports, timings = [], []
        for label, command in (("official", official), ("rust", native)):
            home = project / f"home-{label}"
            home.mkdir()
            (home / "config.json").write_text(json.dumps({"repositories": [
                {"type": "composer", "url": f"http://{secondary}", "only": ["fixture/*"]},
                {"packagist.org": False},
            ]}))
            environment = env | {"COMPOSER_HOME": str(home)}
            requests.clear()
            peak = 0

            def run(options):
                result = subprocess.run([*command, "search", *options, "--no-plugins", "--no-ansi", "--no-interaction"],
                                        cwd=project, env=environment, capture_output=True, timeout=20)
                assert result.returncode == 0, result
                return result.stdout

            output = [run(options) for options in modes]
            assert json.loads(output[0])[0]["name"] == "fixture/installed", output[0]
            assert b"fixture/missing" not in output[0]
            assert json.loads(output[0])[-1]["name"] == "fixture/global", output[0]
            assert requests.count(("primary", "/search?q=fixture+C%2B%2B%2A&type=library", "Bearer primary")) == 1, requests
            assert sum(path == "/list.json" for _, path, _ in requests) == 1, requests
            assert all(path == "/packages.json" or path == "/list.json" or path.startswith("/search?")
                       for _, path, _ in requests)
            assert all(label == token.removeprefix("Bearer ") for label, _, token in requests)
            assert peak == (2 if label == "rust" else 1), peak
            reports.append(output)
            samples = []
            for _ in range(5):
                begin = time.perf_counter()
                assert run(modes[0]) == output[0]
                samples.append(time.perf_counter() - begin)
            timings.append(median(samples))
        assert reports[0] == reports[1], reports
        assert config.read_bytes() == original
    a, b = timings
    print(f"Search text, JSON, filters, endpoint encoding and list cache matched; two origins {a:.3f}s official, {b:.3f}s Rust ({a/b:.2f}x)")


def verify_outdated_metadata(root, official, native):
    project = root / "outdated-v2"
    project.mkdir()
    names = [f"fixture/item-{index}" for index in range(6)]
    requests = []
    peak = active = 0
    lock = threading.Lock()

    def respond(request):
        nonlocal peak, active
        with lock:
            requests.append(request.path)
        if request.path == "/packages.json":
            body = {"packages": [], "metadata-url": "/p2/%package%.json",
                    "available-packages": names + ["fixture/unselected"]}
        elif request.path.startswith("/p2/") and request.path.endswith(".json"):
            name = request.path[len("/p2/"):-len(".json")]
            if name not in names:
                request.send_error(404)
                return
            with lock:
                active += 1
                peak = max(peak, active)
            time.sleep(0.12)
            with lock:
                active -= 1
            body = {"packages": {name: [
                {"name": name, "version": "2.0.0", "version_normalized": "2.0.0.0",
                 "type": "metapackage"},
                {"name": name, "version": "1.0.0", "version_normalized": "1.0.0.0",
                 "type": "metapackage"},
            ]}}
        else:
            request.send_error(404)
            return
        body = json.dumps(body).encode()
        request.send_response(200)
        request.send_header("Content-Length", str(len(body)))
        request.end_headers()
        request.wfile.write(body)

    with server(respond) as authority:
        manifest = {
            "name": "fixture/outdated-http", "version": "1.0.0", "config": {"secure-http": False},
            "require": {name: "^1" for name in names},
            "repositories": [{"type": "composer", "url": f"http://{authority}"}, {"packagist.org": False}],
        }
        (project / "composer.json").write_text(json.dumps(manifest))
        inventory = project / "vendor/composer/installed.json"
        inventory.parent.mkdir(parents=True)
        inventory.write_text(json.dumps({"packages": [
            {"name": name, "version": "1.0.0", "type": "metapackage"} for name in names
        ]}))
        before = inventory.read_bytes()
        options = ["outdated", "--format=json", "--direct", "--no-plugins", "--no-ansi", "--no-interaction"]
        env = {key: value for key, value in os.environ.items() if not key.startswith("COMPOSER")}
        env["COMPOSER_MAX_PARALLEL_HTTP"] = "4"
        output, timings = [], []
        for label, command in (("official", official), ("rust", native)):
            samples = []
            for iteration in range(5):
                home = project / f"{label}-{iteration}"
                home.mkdir()
                requests.clear()
                peak = 0
                start = time.perf_counter()
                result = subprocess.run([*command, *options], cwd=project, env=env | {"COMPOSER_HOME": str(home)},
                                        capture_output=True, timeout=20)
                samples.append(time.perf_counter() - start)
                assert result.returncode == 0, result
                assert all(f"/p2/{name}.json" in requests for name in names), requests
                assert not any("unselected" in request for request in requests)
                if label == "rust":
                    assert sorted(requests) == sorted(["/packages.json"] + [f"/p2/{name}.json" for name in names]), requests
                    assert 2 <= peak <= 4, peak
                    assert not result.stderr, result.stderr
                else:
                    assert result.stderr == b"Warning: Accessing 127.0.0.1 over http which is an insecure protocol.\n"
                output.append(result.stdout)
            timings.append(median(samples))
        assert all(result == output[0] for result in output), (output[0], output[-1])
        assert [row["latest"] for row in json.loads(output[0])["installed"]] == ["2.0.0"] * len(names)
        assert inventory.read_bytes() == before
    a, b = timings
    print(f"Outdated v2 metadata selection and concurrency matched; {a:.3f}s official, {b:.3f}s Rust ({a/b:.2f}x)")


if __name__ == "__main__":
    main()
