#!/usr/bin/env python3
"""Measure an installed WordPress site, validating every HTTP response.

Uses the same document root, port, Host, and serial request
workload for both engines, with explicit per-engine ini arguments. No page/output
cache and no WordPress modifications.
The site/database must already be installed. Disable cron/external HTTP on a
benchmark fixture to avoid unrelated background work. JSON retains all samples.

Example:
  python3 tests/bench/wordpress.py --root /path/to/installed/wordpress \
      --port 18081 --output /tmp/wordpress.json
  # Explicitly disable PHP opcode caching for the uncached comparison:
  python3 tests/bench/wordpress.py --root /path/to/installed/wordpress \
      --port 18081 --reference-arg=-dopcache.enable=0 \
      --output /tmp/wordpress-uncached.json
"""
import argparse
import hashlib
import http.client
import json
import math
import platform
import socket
import statistics
import subprocess
import time
from pathlib import Path


def request(port, path):
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=60)
    start = time.perf_counter_ns()
    try:
        connection.request("GET", path, headers={"Host": f"127.0.0.1:{port}"})
        response = connection.getresponse()
        body = response.read()
        elapsed = (time.perf_counter_ns() - start) / 1e6
        return {"ms": elapsed, "status": response.status, "bytes": len(body),
                "sha256": hashlib.sha256(body).hexdigest()}, body
    finally:
        connection.close()


def measure(args, label, executable, extra, expected):
    command = [str(executable), "-n", *extra, "-S", f"127.0.0.1:{args.port}",
               "-t", str(args.root)]
    log_path = args.output.with_suffix(f".{label}.log")
    samples = []
    with log_path.open("wb") as log:
        process = subprocess.Popen(command, stdout=log, stderr=subprocess.STDOUT)
        try:
            deadline = time.monotonic() + 30
            while True:
                if process.poll() is not None:
                    raise RuntimeError(f"{label} exited; see {log_path}")
                try:
                    with socket.create_connection(("127.0.0.1", args.port), timeout=.1):
                        break
                except OSError:
                    if time.monotonic() >= deadline:
                        raise RuntimeError(f"{label} did not listen; see {log_path}")
                    time.sleep(.05)
            for i in range(args.warmup + args.requests):
                sample, body = request(args.port, args.path)
                if sample["status"] != 200:
                    raise RuntimeError(f"{label} returned HTTP {sample['status']}")
                if expected is None:
                    expected = body
                    args.output.with_suffix(".reference.html").write_bytes(body)
                if body != expected:
                    mismatch = args.output.with_suffix(f".{label}.mismatch.html")
                    mismatch.write_bytes(body)
                    raise RuntimeError(f"{label} response {i} differs; saved {mismatch}")
                sample["warmup"] = i < args.warmup
                samples.append(sample)
        finally:
            process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
    times = sorted(s["ms"] for s in samples if not s["warmup"])
    result = {"command": command, "samples": samples, "median_ms": statistics.median(times),
              "min_ms": times[0], "p95_ms": times[math.ceil(.95 * len(times)) - 1],
              "first_request_ms": samples[0]["ms"]}
    print(f"{label}: median {result['median_ms']:.3f} ms, p95 {result['p95_ms']:.3f} ms", flush=True)
    return result, expected


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, required=True)
    parser.add_argument("--candidate", type=Path, default=Path(__file__).resolve().parents[2] / "target/release/php-rs")
    parser.add_argument("--reference", type=Path, default=Path("/opt/homebrew/bin/php"))
    parser.add_argument("--reference-arg", action="append", default=[])
    parser.add_argument("--candidate-arg", action="append", default=[])
    parser.add_argument("--port", type=int, default=18081)
    parser.add_argument("--path", default="/")
    parser.add_argument("--warmup", type=int, default=3)
    parser.add_argument("--requests", type=int, default=20)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if args.requests < 1 or args.warmup < 0:
        parser.error("requests must be positive and warmup nonnegative")
    args.root = args.root.resolve()
    args.output.parent.mkdir(parents=True, exist_ok=True)
    # Fail before launching either engine if another service owns the port.
    with socket.socket() as probe:
        probe.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        probe.bind(("127.0.0.1", args.port))
    result = {"platform": platform.platform(), "machine": platform.machine(),
              "root": str(args.root), "path": args.path, "warmup": args.warmup,
              "requests": args.requests,
              "reference_version": subprocess.check_output([str(args.reference), "-n", "-v"], text=True)}
    result["reference"], body = measure(args, "reference", args.reference, args.reference_arg, None)
    result["candidate"], _ = measure(args, "candidate", args.candidate, args.candidate_arg, body)
    result["candidate_over_reference"] = result["candidate"]["median_ms"] / result["reference"]["median_ms"]
    args.output.write_text(json.dumps(result, indent=2) + "\n")
    print(f"Candidate/reference latency: {result['candidate_over_reference']:.3f}x; all bodies byte-identical")


if __name__ == "__main__":
    main()
