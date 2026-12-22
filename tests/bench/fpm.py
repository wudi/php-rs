#!/usr/bin/env python3
"""Compare fresh and warm local FPM requests with matching response bodies."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import hashlib
import json
import math
from pathlib import Path
import socket
import statistics
import struct
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]


def record(kind, data=b""):
    return struct.pack("!BBHHBB", 1, kind, 1, len(data), 0, 0) + data


def field(name, value):
    def length(size):
        return bytes([size]) if size < 128 else struct.pack("!I", size | 0x80000000)

    key, data = name.encode(), value.encode()
    return length(len(key)) + length(len(data)) + key + data


def request(address, script):
    params = {"SCRIPT_FILENAME": str(script), "SCRIPT_NAME": "/" + script.name,
              "REQUEST_METHOD": "GET", "REQUEST_URI": "/" + script.name,
              "DOCUMENT_ROOT": str(script.parent), "SERVER_PROTOCOL": "HTTP/1.1",
              "SERVER_NAME": "localhost", "SERVER_PORT": "80", "REMOTE_ADDR": "127.0.0.1"}
    data = b"".join(field(k, v) for k, v in params.items())
    packet = record(1, struct.pack("!HB5x", 1, 0)) + record(4, data) + record(4) + record(5)
    output = bytearray()
    start = time.perf_counter_ns()
    with socket.socket(socket.AF_UNIX) as sock:
        sock.settimeout(30)
        sock.connect(str(address))
        sock.sendall(packet)
        with sock.makefile("rb") as stream:
            while True:
                header = stream.read(8)
                if len(header) != 8:
                    raise RuntimeError("FastCGI stream closed before END_REQUEST")
                version, kind, ident, size, pad, _ = struct.unpack("!BBHHBB", header)
                body = stream.read(size)
                if version != 1 or ident != 1 or len(body) != size or len(stream.read(pad)) != pad:
                    raise RuntimeError("malformed FastCGI record")
                if kind == 6:
                    output.extend(body)
                elif kind == 7 and body:
                    raise RuntimeError(body[:512])
                elif kind == 3:
                    if len(body) != 8 or body[:5] != bytes(5):
                        raise RuntimeError("failed FastCGI request")
                    break
    elapsed = (time.perf_counter_ns() - start) / 1e6
    headers, sep, body = output.partition(b"\r\n\r\n")
    if not sep or any(h.lower().startswith(b"status:") and h.split()[1:2] != [b"200"]
                      for h in headers.splitlines()):
        raise RuntimeError(headers[:512])
    return body, elapsed


@contextmanager
def server(executable, mode, workers):
    with tempfile.TemporaryDirectory(prefix="phprs-", dir="/tmp") as tmp:
        folder = Path(tmp)
        address = folder / "fpm.sock"
        config = folder / "fpm.conf"
        config.write_text(f"[global]\ndaemonize = no\nerror_log = {folder}/error.log\n"
                          f"[www]\nlisten = {address}\n"
                          f"pm = static\npm.max_children = {workers}\npm.max_requests = 0\n")
        cmd = [executable, "-n", "-F", "-y", config]
        if mode != "php-rs":
            jit = "tracing" if mode == "tracing" else "off"
            cmd.extend(["-d", "opcache.enable=1", "-d", f"opcache.jit={jit}",
                        "-d", "opcache.jit_buffer_size=64M"])
        start = time.monotonic()
        proc = subprocess.Popen(cmd)
        try:
            while not address.exists():
                if proc.poll() is not None or time.monotonic() - start > 15:
                    raise RuntimeError(f"{mode} failed to listen")
                time.sleep(.005)

            yield address, folder, proc, start
        finally:
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()


def benchmark(args, executable, mode, expected):
    with server(executable, mode, args.workers) as (address, folder, proc, start):
        def checked(_):
            body, ms = request(address, args.script)
            if body != expected:
                raise RuntimeError(f"{mode} response differs from the reference CLI")
            return ms

        cold = checked(0)
        startup = (time.monotonic() - start) * 1000
        if mode != "php-rs":
            probe = folder / "probe.php"
            probe.write_text("<?php echo json_encode(opcache_get_status(false));")
            status = json.loads(request(address, probe)[0])
            if not status or not status["opcache_enabled"] or status["jit"]["on"] != (mode == "tracing"):
                raise RuntimeError(f"{mode} did not activate")
        with ThreadPoolExecutor(args.clients) as pool:
            list(pool.map(checked, range(args.workers * 10)))
            start = time.monotonic()
            samples = sorted(pool.map(checked, range(args.requests)))
            seconds = time.monotonic() - start
        rows = subprocess.check_output(["ps", "-axo", "pid=,ppid=,rss="], text=True)
        rss = sum(int(rss) for pid, parent, rss in (line.split() for line in rows.splitlines())
                  if proc.pid in (int(pid), int(parent)))
        return dict(mode=mode, workers=args.workers, clients=args.clients, requests=args.requests,
                    startup_through_first_ms=startup, first_ms=cold, rps=args.requests / seconds,
                    median_ms=statistics.median(samples), p95_ms=samples[math.ceil(.95 * len(samples)) - 1],
                    p99_ms=samples[math.ceil(.99 * len(samples)) - 1], summed_rss_kib=rss,
                    sha256=hashlib.sha256(expected).hexdigest())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    compare = parser.add_mutually_exclusive_group(required=True)
    compare.add_argument("--reference-fpm", type=Path)
    compare.add_argument("--baseline", type=Path, help="compare two php-rs FPM releases with -n")
    parser.add_argument("--pairs", type=int, default=1, help="alternating A/B pairs with --baseline")
    parser.add_argument("--reference-cli", type=Path, default=ROOT / "target/php-reference-8.5.14-dev/sapi/cli/php")
    parser.add_argument("--candidate", type=Path, default=ROOT / "target/release/php-fpm")
    parser.add_argument("--script", type=Path, default=Path(__file__).with_name("fpm_request.php"))
    parser.add_argument("--workers", type=int, default=4)
    parser.add_argument("--clients", type=int, default=4)
    parser.add_argument("--requests", type=int, default=1000)
    args = parser.parse_args()
    if min(args.workers, args.clients, args.requests, args.pairs) < 1:
        parser.error("worker, client, request and pair counts must be positive")
    if args.reference_fpm and args.pairs != 1:
        parser.error("--pairs requires --baseline")
    args.script = args.script.resolve()
    reference = subprocess.run([args.reference_cli, "-n", args.script], capture_output=True, check=True)
    if reference.stderr:
        raise RuntimeError(reference.stderr[:512])
    expected = reference.stdout
    if args.baseline:
        builds = {"baseline": args.baseline.resolve(), "php-rs": args.candidate.resolve()}
        hashes = {name: hashlib.sha256(path.read_bytes()).hexdigest() for name, path in builds.items()}
        for pair in range(args.pairs):
            order = list(builds) if pair % 2 == 0 else list(reversed(builds))
            for position, name in enumerate(order):
                result = benchmark(args, builds[name], "php-rs", expected)
                result.update(mode=name, pair=pair, position=position, binary_sha256=hashes[name])
                print(json.dumps(result), flush=True)
        for name, path in builds.items():
            if hashlib.sha256(path.read_bytes()).hexdigest() != hashes[name]:
                raise RuntimeError(f"{name} changed during the benchmark")
        return
    for mode in ("opcache", "tracing", "php-rs"):
        exe = args.candidate if mode == "php-rs" else args.reference_fpm
        print(json.dumps(benchmark(args, exe, mode, expected)), flush=True)


if __name__ == "__main__":
    main()
