#!/usr/bin/env python3
"""Measure cold/warm include heap metrics without assuming PHP model equivalence.

Repeat --binary for saved versions and a reference PHP. Every version uses the
same generated files and port, but a fresh process/cache for each string count.
Each JSON line contains startup, cold, warm and limited warm request responses.
"""

import argparse
import http.client
import json
from pathlib import Path
import socket
import subprocess
import tempfile
import time
from urllib.parse import urlencode

ROOT = Path(__file__).resolve().parents[2]
DRIVER = b'''<?php
header('Content-Type: text/plain');
if (isset($_GET['skip'])) { echo 'primed'; return; }
ini_set('memory_limit', $_GET['limit'] ?? '-1');
$before = memory_get_usage();
memory_reset_peak_usage();
$value = require __DIR__ . '/payload.php';
$peak = memory_get_peak_usage();
$realPeak = memory_get_peak_usage(true);
$after = memory_get_usage();
echo $value, ':', $before, ':', $peak, ':', $realPeak, ':', $after, "\\n";
'''


def measure(binary, directory, port, limits, warm_requests):
    requests = []
    elapsed = []
    server_exit = None
    with (directory / 'server.log').open('wb') as log:
        process = subprocess.Popen(
            [str(binary), '-n', '-S', f'127.0.0.1:{port}', '-t', str(directory)],
            stdout=log, stderr=subprocess.STDOUT)
        try:
            for _ in range(200):
                if process.poll() is not None:
                    raise RuntimeError((directory / 'server.log').read_text())
                try:
                    with socket.create_connection(('127.0.0.1', port), timeout=.1):
                        break
                except OSError:
                    time.sleep(.05)
            else:
                raise RuntimeError('server startup timeout')
            paths = ['/?skip=1', '/'] + ['/'] * warm_requests
            paths.extend('/?' + urlencode({'limit': limit}) for limit in limits)
            for path in paths:
                connection = http.client.HTTPConnection('127.0.0.1', port, timeout=45)
                try:
                    started = time.perf_counter_ns()
                    connection.request('GET', path)
                    response = connection.getresponse()
                    requests.append([response.status, response.read().decode(errors='replace')])
                    elapsed.append(time.perf_counter_ns() - started)
                except (OSError, http.client.HTTPException) as error:
                    # A hard compilation OOM can terminate the worker process.
                    # Record a confirmed exit; a live-server network failure is
                    # still an error rather than a successful measurement.
                    server_exit = process.wait(timeout=1)
                    requests.append([None, f'server exited {server_exit} ({type(error).__name__})'])
                    elapsed.append(time.perf_counter_ns() - started)
                    break
                finally:
                    connection.close()
        finally:
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
    return requests, elapsed, server_exit


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', action='append', type=Path)
    parser.add_argument('--counts', nargs='+', type=int, default=[0, 128, 1024, 4096])
    parser.add_argument('--limits', nargs='*', default=['2M', '4M'])
    parser.add_argument('--warm-requests', type=int, default=5)
    args = parser.parse_args()
    if any(count < 0 for count in args.counts):
        parser.error('string counts must be nonnegative')
    if args.warm_requests < 1:
        parser.error('at least one warm request is required')
    binaries = args.binary or [ROOT / 'target/release/php-rs',
                              ROOT / 'target/php-reference-8.5.14-dev/sapi/cli/php']
    with tempfile.TemporaryDirectory(prefix='php-rs-thaw-') as temporary:
        directory = Path(temporary)
        (directory / 'index.php').write_bytes(DRIVER)
        with socket.socket() as sock:
            sock.bind(('127.0.0.1', 0))
            port = sock.getsockname()[1]
        for count in args.counts:
            values = ','.join(f"'value_{index:05d}'" for index in range(count))
            (directory / 'payload.php').write_text(
                '<?php function payload(){return [' + values + '];} return ' + str(count) + ';')
            for binary in binaries:
                binary = binary.resolve()
                requests, elapsed, server_exit = measure(
                    binary, directory, port, args.limits, args.warm_requests)
                print(json.dumps({'count': count, 'binary': str(binary),
                                  'requests': requests, 'elapsed_ns': elapsed,
                                  'server_exit': server_exit}), flush=True)


if __name__ == '__main__':
    main()
