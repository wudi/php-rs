#!/usr/bin/env python3
"""Check cache invalidation and request heap accounting in a warm FPM worker."""
import argparse
import os
from pathlib import Path
import subprocess

from fpm import ROOT, request, server


def check(candidate, reference):
    with server(candidate, "php-rs", 1) as (address, folder, process, _):
        responses = 0
        main = folder / "main.php"
        library = folder / "library.php"
        new = folder / "next.php"
        main.write_text("""<?php
clearstatcache(true);
try {
    echo require __DIR__ . '/library.php';
} catch (ParseError $error) {
    echo 'parse error';
}
""")

        def compare(script):
            nonlocal responses
            expected = subprocess.check_output([reference, "-n", script])
            for _ in range(3):
                body, _ = request(address, script)
                if body != expected:
                    raise AssertionError(f"{script.name}: expected {expected!r}, got {body!r}")
                responses += 1

        # Preserve size and mtime between A and B. The worker must honor
        # explicit invalidation even within its usual revalidation window.
        for value in ("A", "B", None, "C"):
            if value is None:
                new.write_text("<?php echo ;")
            else:
                new.write_text("<?php function f() { static $i = 0; return '"
                               + value + "' . ++$i; } return f();")
            os.utime(new, ns=(1700000000000000000, 1700000000000000000))
            new.replace(library)
            compare(main)

        for case in ("basics/include_replaced_file.php", "oop/trait_autoload_order.php",
                     "memory/request_accounting.php", "reflection/declared_materialized.php",
                     "oop/request_class_lifetime.php"):
            script = folder / Path(case).name
            script.write_bytes((ROOT / "tests/cases" / case).read_bytes())
            compare(script)

        # Retain a nested literal in the worker cache until TLS teardown.
        (folder / "nested.php").write_text("<?php return [[1], [2]];")
        script = folder / "shutdown.php"
        script.write_text("<?php echo (require __DIR__ . '/nested.php')[1][0];")
        compare(script)
    if process.returncode != 0:
        raise AssertionError(f"FPM exited with status {process.returncode}")
    print(f"{responses} FPM responses byte-identical, clean shutdown")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--candidate", type=Path, default=ROOT / "target/release/php-fpm")
    parser.add_argument("--reference", type=Path,
                        default=ROOT / "target/php-reference-8.5.14-dev/sapi/cli/php")
    args = parser.parse_args()
    check(args.candidate.resolve(), args.reference.resolve())
