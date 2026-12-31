#!/usr/bin/env python3
"""Compare the packaged WASI command with the pinned PHP CLI."""

import argparse
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "bench"))
from rust_fixtures import case_source


# Fixtures run against both interpreters in fresh, independent directories.
CASES = (
    "arrays/foreach_ref_cursor_mid_loop.php",
    "closures/bind.php",
    "datetime/basic.php",
    "functions/generators.php",
    "general_functions/phpinfo_streams.php",
    "json/encode.php",
    "oop/exceptions.php",
    "pcre/basic.php",
    "serialize/roundtrip.php",
    "streams/basic.php",
    "strings/search_replace.php",
)


def run(command, script, source, directory):
    directory.mkdir()
    (directory / Path(script).name).write_bytes(source)
    result = subprocess.run(
        [*command, script],
        cwd=directory,
        env={**os.environ, "TZ": "UTC"},
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        timeout=30,
        check=False,
    )
    return result.returncode, result.stdout


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("module", type=Path)
    parser.add_argument("--reference", required=True, type=Path)
    parser.add_argument("--wasmtime", default="wasmtime")
    args = parser.parse_args()
    reference = args.reference.resolve(strict=True)
    module = args.module.resolve(strict=True)
    wasmtime = shutil.which(args.wasmtime)
    if wasmtime is None:
        parser.error(f"Wasmtime executable not found: {args.wasmtime}")
    wasmtime = os.path.abspath(wasmtime)
    version = subprocess.check_output([reference, "-n", "-v"], text=True).splitlines()[0]
    if not version.startswith("PHP 8.5.14-dev "):
        parser.error(f"Expected PHP 8.5.14-dev, got {version}")
    print(version, flush=True)
    subprocess.run([wasmtime, "--version"], check=True)

    failures = 0
    for name in CASES:
        with tempfile.TemporaryDirectory(prefix="php-rs-wasi-compat-") as tmp:
            root = Path(tmp).resolve()
            filename = Path(name).name
            source = case_source(name)
            native_dir = root / "php"
            guest_dir = "/work"
            status, output = run([reference, "-n"], filename, source, native_dir)
            # PHP diagnostics may include absolute paths to the fixture.
            expected = status, output.replace(
                os.fsencode(native_dir) + b"/", os.fsencode(guest_dir) + b"/"
            )
            actual = run(
                [wasmtime, "run", f"--dir=.::{guest_dir}", module],
                f"{guest_dir}/{filename}",
                source,
                root / "wasi",
            )
            if expected == actual:
                print(f"PASS {name}", flush=True)
            else:
                failures += 1
                print(f"FAIL {name}\nPHP  {expected!r}\nWASI {actual!r}", flush=True)
    print(f"{len(CASES) - failures}/{len(CASES)} WASI compatibility cases passed")
    return int(failures != 0)


if __name__ == "__main__":
    raise SystemExit(main())
