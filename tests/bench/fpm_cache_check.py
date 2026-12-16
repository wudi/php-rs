#!/usr/bin/env python3
"""Exercise a single warm FPM worker across replacements and invalidations."""
import argparse
import os
from pathlib import Path
import subprocess

from fpm import ROOT, request, server


def check(candidate, reference):
    with server(candidate, "php-rs", 1) as (address, folder, _, _):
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
            expected = subprocess.check_output([reference, "-n", script])
            for _ in range(3):
                body, _ = request(address, script)
                if body != expected:
                    raise AssertionError(f"{script.name}: expected {expected!r}, got {body!r}")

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

        for case in ("basics/include_replaced_file.php", "oop/trait_autoload_order.php"):
            script = folder / Path(case).name
            script.write_bytes((ROOT / "tests/cases" / case).read_bytes())
            compare(script)
    print("18 FPM responses byte-identical")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--candidate", type=Path, default=ROOT / "target/release/php-fpm")
    parser.add_argument("--reference", type=Path,
                        default=ROOT / "target/php-reference-8.5.14-dev/sapi/cli/php")
    args = parser.parse_args()
    check(args.candidate.resolve(), args.reference.resolve())
