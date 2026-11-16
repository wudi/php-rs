#!/usr/bin/env python3
"""Compare Composer resolution against a delayed local metadata repository."""

import argparse
from http.server import BaseHTTPRequestHandler
import json
import os
from pathlib import Path
import shutil
from statistics import median
import subprocess
import tempfile
from threading import Lock
import time

from composer_downloads import origin


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("phar", type=Path)
    parser.add_argument("--php", default=shutil.which("php"))
    parser.add_argument("--php-rs", type=Path, default=Path("target/release/php-rs"))
    parser.add_argument("--include-vm", action="store_true",
                        help="also resolve packages using the php-rs VM")
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--packages", type=int, default=32)
    parser.add_argument("--parallel-http", type=int, choices=range(1, 51), metavar="1-50")
    args = parser.parse_args()
    if args.runs < 1 or args.packages < 1:
        parser.error("--runs and --packages must be positive")

    phar = str(args.phar.resolve(strict=True))
    binary = str(args.php_rs.resolve(strict=True))
    commands = {"official": [args.php, phar], "php-rs": [binary, "composer"]}
    if args.include_vm:
        commands["php-rs-vm"] = commands["php-rs"]
    packages = {f"fixture/package-{i:02d}": "1.0.0" for i in range(args.packages)}
    active = peak = 0
    requests = {}
    guard = Lock()

    class MetadataHandler(BaseHTTPRequestHandler):
        def send_json(self, data):
            body = json.dumps(data).encode()
            self.send_response(200)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self):
            nonlocal active, peak
            if self.path == "/packages.json":
                self.send_json({"packages": {}, "metadata-url": "/p2/%package%.json"})
                return
            name = self.path.removeprefix("/p2/").removesuffix(".json")
            if self.path != f"/p2/{name}.json" or name not in packages:
                self.send_error(404)
                return
            with guard:
                requests[name] = requests.get(name, 0) + 1
                active += 1
                peak = max(active, peak)
            try:
                time.sleep(0.25)
                self.send_json({"packages": {name: [
                    {"name": name, "version": packages[name], "type": "metapackage"},
                ]}})
            finally:
                with guard:
                    active -= 1

        def log_message(self, *_):
            pass

    samples = {label: [] for label in commands}
    expected = None
    with tempfile.TemporaryDirectory(prefix="composer-metadata-") as tmp, origin(MetadataHandler) as url:
        root = Path(tmp)
        env = {key: value for key, value in os.environ.items()
               if not key.startswith(("COMPOSER", "PHP_RS_COMPOSER"))
               and not key.lower().endswith("_proxy")}
        env.update(COMPOSER_HOME=str(root / "home"), XDG_CACHE_HOME=str(root / "runtime"),
                   COMPOSER_ROOT_VERSION="1.0.0", PHP_RS_COMPOSER_PHP=args.php,
                   PHP_RS_COMPOSER_PHAR=phar, NO_PROXY="127.0.0.1")
        if args.parallel_http is not None:
            env["COMPOSER_MAX_PARALLEL_HTTP"] = str(args.parallel_http)
        manifest = json.dumps({
            "name": "fixture/root", "require": packages, "config": {"secure-http": False},
            "repositories": [{"packagist.org": False}, {"type": "composer", "url": url}],
        }).encode()
        subprocess.run([*commands["php-rs"], "update", "--help"], cwd=root, env=env,
                       capture_output=True, check=True, timeout=30)
        for run in range(args.runs):
            labels = list(commands)
            if run % 2:
                labels.reverse()
            for label in labels:
                project = root / f"{label}-{run}"
                project.mkdir()
                (project / "composer.json").write_bytes(manifest)
                with guard:
                    requests.clear()
                    peak = 0
                case_env = env | {"PHP_RS_COMPOSER_PHP": binary} if label == "php-rs-vm" else env
                start = time.perf_counter()
                result = subprocess.run([*commands[label], "update", "--no-install", "--no-cache",
                                         "--no-plugins", "--no-scripts", "--no-audit", "--no-interaction"],
                                        cwd=project, env=case_env, capture_output=True, timeout=60)
                elapsed = time.perf_counter() - start
                if result.returncode:
                    raise SystemExit(result.stderr.decode(errors="replace"))
                assert not (project / "vendor").exists()
                assert (project / "composer.json").read_bytes() == manifest
                assert requests == dict.fromkeys(packages, 1), requests
                if args.parallel_http is not None:
                    assert peak <= args.parallel_http, (label, peak)
                lock = (project / "composer.lock").read_bytes()
                selected = {p["name"]: p["version"] for p in json.loads(lock)["packages"]}
                assert selected == packages
                actual = (lock, result.stdout, result.stderr)
                if expected is None:
                    expected = actual
                assert actual == expected, label
                samples[label].append(elapsed)
                print(f"{run + 1} {label:9} {elapsed:.3f}s, {len(requests)} metadata requests, peak {peak}",
                      flush=True)
    for label, times in samples.items():
        print(f"{label}: median {median(times):.3f}s")
    print("Lock bytes and command output matched")


if __name__ == "__main__":
    main()
