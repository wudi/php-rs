#!/usr/bin/env python3
"""Measure fresh native workers with and without inherited padding."""
import argparse
import hashlib
import http.client
import json
import os
import random
import socket
import statistics
import subprocess
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
INT = ROOT / "tests/bench/dimension_reads.php"
PARSER = ROOT / "tests/bench/frameworks/nikic_php_parser.php"


def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()

def invoke(binary, script, args, corpora, pad):
    env = {
        k: v
        for k, v in os.environ.items()
        if not k.startswith("PHPRS_") and k != "ZZPAD"
    }
    env.update(PHPRS_CORPORA=corpora, PHPRS_BENCH_WARM="1" if script == PARSER else "0")
    if pad is not None:
        env["ZZPAD"] = "x" * pad
    if script == INT:
        env["PHPRS_BENCH_RESULT"] = "1"
    cmd = [
        str(binary),
        "-n",
        "-d",
        "opcache.enable=0",
        "-d",
        "opcache.enable_cli=0",
        "-d",
        "opcache.jit=disable",
        "-d",
        "opcache.jit_buffer_size=0",
        "-d",
        "pcre.jit=0",
        str(script),
        *args,
    ]
    result = subprocess.run(cmd, env=env, capture_output=True, text=True)
    if result.returncode:
        raise RuntimeError(result.stderr[-500:])
    payload = json.loads(result.stdout.strip().splitlines()[-1])
    return {
        "metric": float(
            payload["ns_per_iteration"] if script == INT else payload["passes_ms"][1]
        ),
        "checksum": payload["sum" if script == INT else "check"],
        "status": result.returncode,
    }

def request(port, workload):
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=30)
    conn.request("GET", "/?workload=" + workload)
    response = conn.getresponse()
    body = response.read()
    conn.close()
    result = json.loads(body)
    return result, response.status, hashlib.sha256(body).hexdigest()

def worker_once(binary, script, corpora, pad):
    """Launch one independent ordinary worker and make one request."""
    with tempfile.TemporaryDirectory(prefix="phprs-worker-") as td:
        router = Path(td) / "router.php"
        router.write_text(
            "<?php $w=$_GET['workload']??''; "
            "if($w==='integer'){ $argv=['router','packed']; "
            "putenv('PHPRS_BENCH_RESULT=1'); include "
            + repr(str(INT))
            + "; } elseif($w==='parser'){ $argv=['router','1']; include "
            + repr(str(PARSER))
            + "; }"
        )
        probe = socket.socket()
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
        probe.close()
        env = os.environ.copy()
        env.update(
            PHPRS_CORPORA=corpora,
            PHPRS_BENCH_WARM="1" if script == PARSER else "0",
        )
        if pad is None:
            env.pop("ZZPAD", None)
        else:
            env["ZZPAD"] = "x" * pad
        cmd = [
            str(binary), "-n", "-d", "opcache.enable=0", "-d", "opcache.enable_cli=0",
            "-d", "opcache.jit=disable", "-d", "opcache.jit_buffer_size=0",
            "-d", "pcre.jit=0", "serve", "--listen", f"127.0.0.1:{port}",
            "--docroot", td, "--router", str(router), "--workers", "1",
            "--max-requests", "1", "--quiet",
        ]
        process = subprocess.Popen(cmd, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        try:
            deadline = time.monotonic() + 15
            while True:
                try:
                    with socket.create_connection(("127.0.0.1", port), .2): break
                except OSError:
                    if process.poll() is not None or time.monotonic() > deadline:
                        raise RuntimeError("worker failed to listen")
            payload, status, body_hash = request(port, "integer" if script == INT else "parser")
            return {
                "metric": float(
                    payload["ns_per_iteration"]
                    if script == INT
                    else payload["passes_ms"][1]
                ),
                "checksum": payload["sum" if script == INT else "check"],
                "status": status,
                "body_sha256": body_hash,
            }
        finally:
            process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()

def worker(binary, script, corpora, pad, reps):
    return [worker_once(binary, script, corpora, pad) for _ in range(reps)]

def assert_worker(records, reference, where):
    for record in records:
        if record["status"] != 200:
            raise RuntimeError(f"worker HTTP status mismatch at {where}: {record}")
        if record["checksum"] != reference["checksum"]:
            raise RuntimeError(f"worker checksum mismatch at {where}: {record}")

def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--reps", type=int, default=5)
    parser.add_argument("--sizes")
    parser.add_argument("--seed", type=int, default=0x4E31)
    parser.add_argument("--raw", type=Path)
    parser.add_argument("--confirm", action="store_true")
    parser.add_argument("--integer-only", action="store_true",
                        help="Run the packed-read worker control without a parser corpus")
    parser.add_argument("--php-rs", type=Path, default=Path(os.environ.get("PHP_RS", ROOT / "target/release/php-rs")))
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--ref-php", type=Path, default=Path(os.environ.get("REF_PHP", ROOT / "target/php-reference-8.5.14-dev/sapi/cli/php")))
    args = parser.parse_args()
    corp = os.environ.get("PHPRS_CORPORA", str(ROOT / "target/lsp-corpora"))
    if args.reps < 1:
        parser.error("--reps must be positive")
    sizes = [int(x) for x in args.sizes.split(",") if x.strip()] if args.sizes else list(range(0, 16384, 128))
    random.Random(args.seed).shuffle(sizes)
    arms = [("php-rs", args.php_rs)]
    if args.baseline:
        arms.append(("baseline", args.baseline))
    cli = arms + [("php", args.ref_php)]
    raw = {"config": {"reps": args.reps, "sizes": sizes, "seed": args.seed, "corpora": corp, "arms": [n for n, _ in arms], "binaries_sha256": {n: digest(b) for n, b in cli}, "scripts_sha256": {"integer": digest(INT), "PHP-Parser": digest(PARSER)}}, "workloads": {}}
    workloads = [("integer", INT, ["packed"])]
    if args.integer_only:
        del raw["config"]["scripts_sha256"]["PHP-Parser"]
    else:
        workloads.append(("PHP-Parser", PARSER, ["1"]))
    for name, script, script_args in workloads:
        out = {"ordinary": {}, "pad0": {}, "sizes": {}}
        raw["workloads"][name] = out
        reference = invoke(args.ref_php, script, script_args, corp, None)
        for label, binary in arms:
            out["ordinary"][label] = worker(binary, script, corp, None, args.reps)
            out["pad0"][label] = worker(binary, script, corp, 0, args.reps)
            assert_worker(out["ordinary"][label], reference, f"{name}/ordinary/{label}")
            assert_worker(out["pad0"][label], reference, f"{name}/pad0/{label}")
        for size in sizes:
            row = out["sizes"].setdefault(str(size), {})
            cli_ref = invoke(args.ref_php, script, script_args, corp, size)
            for label, binary in cli:
                if invoke(binary, script, script_args, corp, size)["checksum"] != cli_ref["checksum"]:
                    raise RuntimeError(f"CLI checksum mismatch at {name}/{size}/{label}")
            for label, binary in arms:
                samples = worker(binary, script, corp, size, args.reps)
                assert_worker(samples, cli_ref, f"{name}/{size}/{label}")
                row[label] = samples
        if args.confirm:
            for label, binary in arms:
                medians = {s: statistics.median(x["metric"] for x in row[label]) for s, row in out["sizes"].items()}
                peak = max(medians, key=medians.get)
                peak_samples = worker(binary, script, corp, int(peak), args.reps)
                ordinary_samples = worker(binary, script, corp, None, args.reps)
                assert_worker(peak_samples, invoke(args.ref_php, script, script_args, corp, int(peak)), f"{name}/confirm/{label}/peak")
                assert_worker(ordinary_samples, reference, f"{name}/confirm/{label}/ordinary")
                out.setdefault("confirmation", {})[label] = {"peak_size": int(peak), "peak": peak_samples, "ordinary": ordinary_samples}
    if args.raw:
        args.raw.parent.mkdir(parents=True, exist_ok=True)
        args.raw.write_text(json.dumps(raw, indent=2, sort_keys=True) + "\n")
        print(f"raw={args.raw} raw_sha256={digest(args.raw)}")

if __name__ == "__main__":
    main()
