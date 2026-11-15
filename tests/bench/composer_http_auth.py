#!/usr/bin/env python3
"""Check native Composer HTTP auth, precedence and redirect isolation."""

import argparse
import base64
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from io import BytesIO
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import threading
import zipfile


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
        verify(Path(temporary), official, native)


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


if __name__ == "__main__":
    main()
