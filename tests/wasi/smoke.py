#!/usr/bin/env python3
"""Exercise the WASI command through Wasmtime and test raw WASI arguments."""

import argparse
import errno
import os
from pathlib import Path
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "bench"))
from rust_fixtures import case_source


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("module", type=Path)
    parser.add_argument("--wasmtime", default="wasmtime")
    parser.add_argument("--node", default="node")
    parser.add_argument("--reference", type=Path)
    args = parser.parse_args()
    module = args.module.resolve()
    reference = args.reference.resolve() if args.reference else None
    wasmtime = os.path.abspath(args.wasmtime) if os.sep in args.wasmtime else args.wasmtime

    with tempfile.TemporaryDirectory(prefix="php-rs-wasi-") as directory:
        root = Path(directory)
        app = root / "app"
        app.mkdir()
        (root / "outside.txt").write_text("host data")
        (app / "source.txt").write_bytes(b"keep")
        (app / "destination.txt").write_bytes(b"replace")
        (app / "alias.txt").symlink_to("source.txt")
        os.link(app / "source.txt", app / "hardlink.txt")
        (app / "outside-link.txt").symlink_to("../outside.txt")
        (app / "lib.php").write_text(
            "<?php class Library { public static function join($items) { "
            "return implode(':', $items); } }"
        )
        (app / "main.php").write_text(
            "<?php require __DIR__ . '/lib.php'; "
            "$value = Library::join([$argv[1], trim(fgets(STDIN))]); "
            "file_put_contents('result.txt', $value); "
            "echo file_get_contents('result.txt'), PHP_EOL;"
        )

        def invoke(command, php_args, stdin=b"", timeout=30):
            return subprocess.run(
                [*command, *php_args], input=stdin, capture_output=True,
                cwd=app, timeout=timeout, check=False,
            )

        wasm = [wasmtime, "run", "--dir=.", str(module)]

        def expect(php_args, expected, stdin=b"", compare=True, timeout=30):
            result = invoke(wasm, php_args, stdin, timeout=timeout)
            actual = (result.returncode, result.stdout, result.stderr)
            assert actual == expected, (php_args, actual, expected)
            if reference and compare:
                baseline = invoke([str(reference), "-n"], php_args, stdin)
                assert actual == (baseline.returncode, baseline.stdout, baseline.stderr), (
                    php_args, actual, baseline,
                )

        # Allow extra time on the first invocation for cold Wasmtime compilation.
        expect(["main.php", "hello"], (0, b"hello:WASI\n", b""), b"WASI\n", timeout=90)
        assert (app / "result.txt").read_bytes() == b"hello:WASI"
        expect([], (0, b"Standard input code\n", b""),
               b"<?php echo $argv[0], PHP_EOL;")
        expect(["-r", 'fwrite(STDOUT, "a\\0b"); fwrite(STDERR, "err"); exit(7);'],
               (7, b"a\0b", b"err"))
        expect(["-r", 'echo $argv[1], PHP_EOL;', "--", "-arg"],
               (0, b"-arg\n", b""))
        expect(
            ["-r", 'echo strtotime("2100-01-01 UTC"), ":", preg_match("/hello/", "hello"), PHP_EOL;'],
            (0, b"4102444800:1\n", b""),
        )
        expect(["-r", "exit(125);"], (125, b"", b""))
        expect(["-r", "exit(126);"], (1, b"", b""), compare=False)
        expect(["-r", 'var_dump(@file_get_contents("../outside.txt"));'],
               (0, b"bool(false)\n", b""), compare=False)
        expect(["-r", 'var_dump(@file_get_contents("outside-link.txt"));'],
               (0, b"bool(false)\n", b""), compare=False)
        expect(
            ["-r", 'foreach (["source.txt", "alias.txt", "hardlink.txt"] as $alias) { '
             'var_dump(copy("source.txt", $alias)); } echo file_get_contents("source.txt");'],
            (0, b"bool(false)\n" * 3 + b"keep", b""),
        )
        expect(
            ["-r", 'var_dump(copy("source.txt", "destination.txt")); '
             'echo file_get_contents("destination.txt");'],
            (0, b"bool(true)\nkeep", b""),
        )
        expect(
            ["-r", '$a = stat("source.txt"); $b = stat("destination.txt"); '
             '$f = fstat(fopen("source.txt", "rb")); '
             'var_dump($a["ino"] !== 0 && $a["ino"] !== $b["ino"], '
             '$a["ino"] === $f["ino"] && $a["dev"] === $f["dev"], '
             '$a["nlink"] === 2 && $a["size"] === $f["size"] && $a["size"] === 4); '
             '$link = lstat("alias.txt"); $target = stat("alias.txt"); '
             'var_dump(($link["mode"] & 0170000) === 0120000, '
             '$link["ino"] !== $target["ino"] && $target["ino"] === $a["ino"]); '
             'clearstatcache(); $target = stat("alias.txt"); $link = lstat("alias.txt"); '
             'var_dump($link["ino"] !== $target["ino"]);'],
            (0, b"bool(true)\n" * 6, b""),
        )

        # Wasmtime's CLI rejects non-UTF-8 argv. Inject the same byte arguments
        # through the WASI imports and compare with the native PHP CLI.
        node = os.path.abspath(args.node) if os.sep in args.node else args.node
        byte_args = Path(__file__).with_name("byte_args.mjs").resolve()
        raw_wasm = [node, "--no-warnings", str(byte_args), str(module)]
        def expect_raw(php_args, output):
            result = invoke(raw_wasm, [arg.hex() for arg in php_args])
            assert (result.returncode, result.stdout, result.stderr) == (0, output, b""), result
            if reference:
                baseline = invoke([str(reference), "-n"], php_args)
                assert (baseline.returncode, baseline.stdout, baseline.stderr) == (0, output, b""), baseline

        expect_raw([b"-r", b'echo "\xff";'], b"\xff")
        raw_name = b"script-\xff.php"
        try:
            with open(os.fsencode(app) + b"/" + raw_name, "wb") as file:
                file.write(
                    b"<?php echo basename(__FILE__), PHP_EOL, $argv[0], PHP_EOL, "
                    b"basename(get_included_files()[0]), PHP_EOL;"
                )
        except OSError as error:
            if error.errno != errno.EILSEQ:
                raise
            print("Skipped non-UTF-8 filename on a filesystem that rejects it")
        else:
            expect_raw([raw_name], (raw_name + b"\n") * 3)

        expect(
            ["-r", 'var_dump(extension_loaded("FFI"), class_exists("Fiber"), '
             'function_exists("exec"), in_array("http", stream_get_wrappers()), '
             'in_array("exec", get_extension_funcs("standard")), PCRE_JIT_SUPPORT);'],
            (0, b"bool(false)\n" * 6, b""), compare=False,
        )

        timeout_message = (
            b"\nFatal error: Maximum execution time of 1 second exceeded "
            b"in Command line code on line 1\n"
        )
        # Each sleep is longer than the host test timeout so a check only
        # after the builtin returns would fail this test.
        for body in ["while (true) {}", "sleep(60);", "usleep(60_000_000);"]:
            result = invoke(wasm, ["-r", f'set_time_limit(1); {body} echo "completed";'])
            assert result.returncode == 1 and not result.stderr, result
            assert result.stdout.startswith(timeout_message) and b"completed" not in result.stdout, result

        for filename, expected in [
            ("timeout_reset.php", b"3 seconds\n"),
            ("timeout_disabled.php", b'string(1) "0"\nsurvived\n'),
        ]:
            (app / filename).write_bytes(case_source(f"exec/{filename}"))
            expect([filename], (0, expected, b""))

        for code, diagnostic in [
            ("echo ;", b"Parse error"),
            ('throw new Exception("wasi error");', b"Uncaught Exception: wasi error"),
        ]:
            result = invoke(wasm, ["-r", code])
            assert result.returncode == 1 and diagnostic in result.stdout, result
            assert not result.stderr, result
            if reference:
                baseline = invoke([str(reference), "-n"], ["-r", code])
                assert baseline.returncode == 255 and diagnostic in baseline.stdout, baseline
                assert result.stdout == baseline.stdout and result.stderr == baseline.stderr, (
                    result, baseline,
                )

    print("WASI smoke tests passed")


if __name__ == "__main__":
    main()
