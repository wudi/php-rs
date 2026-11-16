#!/usr/bin/env python3
"""Measure Composer download concurrency across local HTTP origins."""

import argparse
from collections import Counter
from contextlib import ExitStack, contextmanager
from email.utils import formatdate
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from io import BytesIO
import json
import os
from pathlib import Path
import shutil
from statistics import median
import subprocess
import tempfile
from threading import Lock, Thread
import time
import zipfile

from composer_locked import vendor_snapshot


class BenchmarkHTTPServer(ThreadingHTTPServer):
    # Older Python versions default to a listen backlog of five, which
    # can introduce TCP retransmits when Composer opens connections in bulk.
    request_queue_size = 128


@contextmanager
def origin(handler):
    with BenchmarkHTTPServer(("127.0.0.1", 0), handler) as server:
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}"
        finally:
            server.shutdown()
            thread.join()


def run_benchmark(project, urls, php, binary, phar, runs, package_count, operation, retry_status, counters, lock,
                  slow_origin_port, retry_first_origin, include_vm, concurrency):
    packages = [
        {"name": f"fixture/package-{i:02}", "version": "1.0.0",
         "dist": {"type": "zip", "url": f"{urls[i % len(urls)]}/{i}.zip"}}
        for i in range(package_count)
    ]
    manifest = {
        "name": "fixture/root",
        "require": {pkg["name"]: "1.0.0" for pkg in packages},
        "repositories": [{"packagist.org": False}, {"type": "package", "package": packages}],
        "config": {"secure-http": False},
        "scripts": {"pre-install-cmd": "@php probe.php", "pre-update-cmd": "@php probe.php"},
    }
    manifest_bytes = json.dumps(manifest).encode()
    (project / "composer.json").write_bytes(manifest_bytes)
    (project / "probe.php").write_text(
        "<?php file_put_contents(__DIR__ . '/parallel.json', "
        "json_encode(getenv('COMPOSER_MAX_PARALLEL_HTTP')));"
    )
    probe_output = project / "parallel.json"
    env = {key: value for key, value in os.environ.items()
           if not key.startswith(("COMPOSER", "PHP_RS_COMPOSER"))
           and not key.lower().endswith("_proxy")}
    env.update(COMPOSER_ROOT_VERSION="1.0.0", PHP_RS_COMPOSER_PHAR=str(phar),
               PHP_RS_COMPOSER_PHP=php, COMPOSER_HOME=str(project / "home"),
               XDG_CACHE_HOME=str(project / "runtime"), NO_PROXY="127.0.0.1",
               no_proxy="127.0.0.1")
    official = [php, str(phar)]
    native = [str(binary), "composer"]
    flags = ["--no-interaction", "--no-progress", "--no-plugins", "--no-cache"]
    subprocess.run([*official, "update", "--no-install", "--no-audit", *flags],
                   cwd=project, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, check=True)
    subprocess.run([*native, "--version"], cwd=project, env=env, capture_output=True, check=True)
    subprocess.run([*native, "install", "--help"], cwd=project, env=env, capture_output=True, check=True)
    lock_path = project / "composer.lock"
    lock_bytes = lock_path.read_bytes()
    target = project
    create_options = []
    if operation == "create-project":
        target = project / "created"
        template = project / "template.zip"
        with zipfile.ZipFile(template, "w") as archive:
            for name in ("composer.json", "composer.lock", "probe.php"):
                archive.write(project / name, "template/" + name)
        repository = {"type": "package", "package": {
            "name": manifest["name"], "version": "1.0.0", "type": "project",
            "dist": {"type": "zip", "url": template.as_uri()},
        }}
        create_options = [manifest["name"], str(target), "1.0.0", "--repository", json.dumps(repository)]
        probe_output = target / "parallel.json"
    override = str(concurrency)
    cases = [("official", official, None, php), ("php-rs", native, None, php), ("override", native, override, php)]
    if include_vm:
        cases.extend([("php-rs-vm", native, None, str(binary)), ("vm-override", native, override, str(binary))])
    if retry_status == 429:
        cases.append(("official-override", official, override, php))
    expected_requests = {
        f"/{i}.zip": 2 if retry_status and (not retry_first_origin or i % 2 == 0) else 1
        for i in range(package_count)
    }
    retry_count = sum(expected_requests.values()) - package_count
    timings = {label: [] for label, *_ in cases}
    expected = None
    expected_manifest = None
    for run in range(runs):
        order = cases[run % len(cases):] + cases[:run % len(cases)]
        for label, command, parallel, runtime in order:
            case_env = env | {"PHP_RS_COMPOSER_PHP": runtime}
            if parallel is not None:
                case_env["COMPOSER_MAX_PARALLEL_HTTP"] = parallel
            with lock:
                counters.update(active=0, peak=0, requests=Counter(), per_origin=Counter(),
                                origin_peak=0, retry_at={}, retry_delays=[], last_response={},
                                request_order=[])
            probe_output.unlink(missing_ok=True)
            operation_flags = create_options.copy()
            if operation in ("update", "require"):
                operation_flags.append("--no-audit")
            if operation == "require":
                (project / "composer.json").write_bytes(manifest_bytes)
                operation_flags.append("fixture/package-00:1.0.0")
            start = time.perf_counter()
            result = subprocess.run([*command, "-d", str(project), operation, *flags, *operation_flags],
                                    cwd=project, env=case_env, capture_output=True, timeout=60)
            elapsed = time.perf_counter() - start
            if result.returncode:
                raise SystemExit((result.stdout + result.stderr).decode(errors="replace"))
            timings[label].append(elapsed)
            assert counters["requests"] == expected_requests, (label, counters)
            if retry_status == 429:
                delays = counters["retry_delays"]
                assert len(delays) == retry_count and min(delays) >= 0.99, (label, delays)
                if label == "override" and parallel == "1" and retry_first_origin:
                    # The healthy origin must get the only worker before the first retry.
                    assert counters["request_order"][:2] == ["/0.zip", "/1.zip"], counters
            request_count = sum(counters["requests"].values())
            if parallel is not None and (retry_status != 429 or command == native):
                assert counters["peak"] <= int(parallel), counters
            assert json.loads(probe_output.read_bytes()) == (parallel if parallel is not None else False)
            assert (target / "composer.lock").read_bytes() == lock_bytes
            actual_manifest = (target / "composer.json").read_bytes()
            if operation == "require":
                actual_manifest = json.loads(actual_manifest)
                if expected_manifest is None:
                    expected_manifest = actual_manifest
                assert actual_manifest == expected_manifest
            else:
                assert actual_manifest == manifest_bytes
            actual = vendor_snapshot(target / "vendor", with_autoloader=True)
            if expected is None:
                expected = actual
            assert actual == expected, label
            shutil.rmtree(target if operation == "create-project" else target / "vendor")
            origin_timings = ""
            if slow_origin_port is not None:
                completed = counters["last_response"]
                slow = completed[slow_origin_port] - start
                fast = next(at - start for port, at in completed.items() if port != slow_origin_port)
                origin_timings = f", last fast-origin response {fast:.3f}s, last slow-origin response {slow:.3f}s"
            retry_timing = ""
            if retry_status == 429:
                retry_timing = f", shortest retry delay {min(delays):.3f}s"
            print(f"{run + 1} {label:8} {elapsed:.3f}s, {request_count} requests, "
                  f"peak {counters['peak']}, per-origin peak {counters['origin_peak']}"
                  f"{origin_timings}{retry_timing}", flush=True)
    for label, times in timings.items():
        print(f"{label}: median {median(times):.3f}s")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("phar", type=Path)
    parser.add_argument("--php", default=shutil.which("php"))
    parser.add_argument("--php-rs", type=Path, default=Path("target/release/php-rs"))
    parser.add_argument("--include-vm", action="store_true",
                        help="also run the downloader on the php-rs VM")
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--packages", type=int, default=32, help="number of locked ZIP packages")
    parser.add_argument("--concurrency", type=int, choices=range(1, 51), default=4, metavar="1-50",
                        help="worker limit for the explicit concurrency cases")
    failures = parser.add_mutually_exclusive_group()
    failures.add_argument("--retry-once", dest="retry_status", action="store_const", const=503,
                          help="return HTTP 503 once for each archive")
    failures.add_argument("--retry-after", dest="retry_status", action="store_const", const=429,
                          help="return HTTP 429 once per archive and require a one-second retry delay")
    failures.add_argument("--retry-after-date", action="store_true",
                          help="send the retry time as an HTTP date in an HTTP 429 response")
    parser.add_argument("--retry-first-origin", action="store_true",
                        help="apply the selected retry scenario only to the first of two origins")
    parser.add_argument("--operation", choices=("install", "update", "require", "create-project"), default="install")
    parser.add_argument("--origins", type=int, choices=(1, 2), default=2)
    parser.add_argument("--slow-origin-delay", type=float, default=0,
                        help="extra response delay in seconds on the first of two origins")
    args = parser.parse_args()
    if args.retry_after_date:
        args.retry_status = 429
    if args.runs < 1:
        parser.error("--runs must be positive")
    if args.packages < 1:
        parser.error("--packages must be positive")
    if not 0 <= args.slow_origin_delay < 60:
        parser.error("--slow-origin-delay must be between 0 and 60 seconds")
    if args.slow_origin_delay and (args.origins != 2 or args.packages < 2):
        parser.error("--slow-origin-delay requires two origins and at least two packages")
    if args.retry_first_origin and (not args.retry_status or args.origins != 2 or args.packages < 2):
        parser.error("--retry-first-origin requires a retry scenario, two origins and at least two packages")
    buffer = BytesIO()
    with zipfile.ZipFile(buffer, "w") as archive:
        archive.writestr("package/README", "Composer concurrency fixture\n")
    body = buffer.getvalue()
    counters = {}
    lock = Lock()
    slow_origin_port = None
    retry_origin_port = None

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            port = self.server.server_port
            with lock:
                counters["per_origin"][port] += 1
                counters["origin_peak"] = max(counters["origin_peak"], counters["per_origin"][port])
                counters["active"] += 1
                counters["peak"] = max(counters["peak"], counters["active"])
                counters["requests"][self.path] += 1
                counters["request_order"].append(self.path)
                retry = (args.retry_status and counters["requests"][self.path] == 1
                         and (retry_origin_port is None or retry_origin_port == port))
                if self.path in counters["retry_at"]:
                    counters["retry_delays"].append(time.monotonic() - counters["retry_at"][self.path])
            try:
                time.sleep(0.25 + (args.slow_origin_delay if port == slow_origin_port else 0))
                if retry:
                    self.send_response(args.retry_status)
                    if args.retry_status == 429:
                        retry_after = formatdate(time.time() + 2, usegmt=True) if args.retry_after_date else "1"
                        self.send_header("Retry-After", retry_after)
                        with lock:
                            counters["retry_at"][self.path] = time.monotonic()
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return
                self.send_response(200)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
                with lock:
                    counters["last_response"][port] = time.perf_counter()
            finally:
                with lock:
                    counters["active"] -= 1
                    counters["per_origin"][port] -= 1

        def log_message(self, *_):
            pass

    with tempfile.TemporaryDirectory(prefix="composer-downloads-") as tmp, ExitStack() as stack:
        urls = [stack.enter_context(origin(Handler)) for _ in range(args.origins)]
        if args.slow_origin_delay:
            slow_origin_port = int(urls[0].rsplit(":", 1)[1])
        if args.retry_first_origin:
            retry_origin_port = int(urls[0].rsplit(":", 1)[1])
        run_benchmark(Path(tmp), urls, args.php, args.php_rs.resolve(strict=True),
                      args.phar.resolve(strict=True), args.runs, args.packages, args.operation,
                      args.retry_status, counters, lock, slow_origin_port, args.retry_first_origin,
                      args.include_vm, args.concurrency)


if __name__ == "__main__":
    main()
