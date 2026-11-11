#!/usr/bin/env python3
"""Cross-request source-cache differential regression against PHP -n.

Checks request-local constants/statics/classes/closures, identical source at
another path, edits with unchanged length/mtime, and parse-error recovery.
"""
import argparse
import http.client
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import time

MAIN = b'''<?php
header('Content-Type: text/plain');
define('REQUEST_VALUE', (int) $_GET['v']);
try {
    require __DIR__ . '/' . $_GET['file'];
    echo counter(), ',', counter(), ',', Demo::value(), ',', factory()(), "\\n";
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), ' @ ', $e->getFile(), ':', $e->getLine(), "\\n";
}
'''
LIBRARY = b'''<?php
function counter() { static $n = 0; return ++$n + REQUEST_VALUE; }
class Demo { public static function value() { return REQUEST_VALUE + 10; } }
function factory() { return fn() => REQUEST_VALUE; }
echo __FILE__, "\\n";
'''


def run(binary, root, port):
    (root / 'index.php').write_bytes(MAIN)
    library = root / 'library.php'
    library.write_bytes(LIBRARY)
    (root / 'other.php').write_bytes(LIBRARY)
    stamp = library.stat()
    replies = []
    with (root / 'server.log').open('wb') as log:
        proc = subprocess.Popen([str(binary), '-n', '-S', f'127.0.0.1:{port}', '-t', str(root)],
                                stdout=log, stderr=subprocess.STDOUT)
        try:
            for _ in range(200):
                if proc.poll() is not None:
                    raise RuntimeError((root / 'server.log').read_text())
                try:
                    with socket.create_connection(('127.0.0.1', port), timeout=.1):
                        break
                except OSError:
                    time.sleep(.05)
            else:
                raise RuntimeError('server did not start')
            for v, file, source in [
                (1, 'library.php', LIBRARY), (2, 'library.php', LIBRARY),
                (3, 'other.php', LIBRARY),
                (4, 'library.php', LIBRARY.replace(b'+ 10', b'+ 20')),
                (5, 'library.php', b'<?php echo ;'),
                (6, 'library.php', LIBRARY), (1, 'library.php', LIBRARY),
            ]:
                library.write_bytes(source)
                os.utime(library, ns=(stamp.st_atime_ns, stamp.st_mtime_ns))
                conn = http.client.HTTPConnection('127.0.0.1', port, timeout=30)
                try:
                    conn.request('GET', f'/?v={v}&file={file}')
                    response = conn.getresponse()
                    replies.append((response.status, response.read()))
                finally:
                    conn.close()
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
    return replies


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--candidate', type=Path,
                        default=Path(__file__).resolve().parents[2] / 'target/release/php-rs')
    parser.add_argument('--reference', type=Path, default=Path('/opt/homebrew/bin/php'))
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix='php-rs-source-cache-') as directory:
        with socket.socket() as sock:
            sock.bind(('127.0.0.1', 0))
            port = sock.getsockname()[1]
        root = Path(directory)
        expected = run(args.reference, root, port)
        actual = run(args.candidate, root, port)
        for i, (want, got) in enumerate(zip(expected, actual)):
            if want != got:
                raise AssertionError(f'request {i}: expected {want!r}, got {got!r}')
        print(f'{len(actual)} cross-request responses byte-identical')


if __name__ == '__main__':
    main()
