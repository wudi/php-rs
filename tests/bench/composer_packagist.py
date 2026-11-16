#!/usr/bin/env python3
"""Compare default Packagist resolution, installation, and offline cache handoff."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

from composer_locked import vendor_snapshot


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("phar", type=Path)
    parser.add_argument("--php", default=shutil.which("php"))
    parser.add_argument("--php-rs", default=Path("target/release/php-rs"), type=Path)
    args = parser.parse_args()
    commands = {
        "official": [args.php, str(args.phar.resolve(strict=True))],
        "rust": [str(args.php_rs.resolve(strict=True)), "composer"],
    }
    with tempfile.TemporaryDirectory(prefix="composer-packagist-") as temporary:
        verify(Path(temporary), commands, args.php)


def verify(root, commands, php):
    inputs = {
        "name": "fixture/packagist",
        "require": {"monolog/monolog": "^3"},
        "require-dev": {"psr/container": "^2"},
    }
    env = {key: value for key, value in os.environ.items() if not key.startswith("COMPOSER")}
    env["COMPOSER_ROOT_VERSION"] = "1.0.0"
    flags = ["--no-interaction", "--no-plugins", "--no-scripts", "--no-ansi"]

    def run(cmd, cwd, settings):
        result = subprocess.run(cmd, cwd=cwd, env=settings, capture_output=True, text=True, timeout=180)
        assert result.returncode == 0, (cmd, result.stdout, result.stderr)
        return result

    assert "Composer version 2.11.2 " in run([*commands["official"], "--version"], root, env).stdout

    expected_lock = None
    expected_files = None
    for producer, consumer in [("official", "rust"), ("rust", "official")]:
        settings = dict(env, COMPOSER_HOME=str(root / f"{producer}-home"),
                        COMPOSER_CACHE_DIR=str(root / f"{producer}-cache"))
        for label, mode in [(producer, "cold"), (producer, "warm"), (consumer, "handoff")]:
            project = root / f"{producer}-{label}-{mode}"
            project.mkdir()
            manifest = project / "composer.json"
            manifest.write_text(json.dumps(inputs))
            settings["COMPOSER_DISABLE_NETWORK"] = "0" if mode == "cold" else "1"
            start = time.perf_counter()
            action = ["install"] if mode == "warm" else ["update", "--no-audit"]
            run([*commands[label], *action, *flags], project, settings)
            elapsed = time.perf_counter() - start
            lock = json.loads((project / "composer.lock").read_bytes())
            files = vendor_snapshot(project / "vendor", True)
            if expected_lock is None:
                expected_lock, expected_files = lock, files
            assert lock == expected_lock, (label, mode,
                sorted(key for key in lock.keys() | expected_lock.keys()
                       if lock.get(key) != expected_lock.get(key)))
            assert files == expected_files, (
                label, mode,
                sorted(path for path in files.keys() | expected_files.keys()
                       if files.get(path) != expected_files.get(path)),
            )
            run([php, "-r", "require 'vendor/autoload.php'; "
                 "exit(class_exists('Monolog\\Logger') && interface_exists('Psr\\Container\\ContainerInterface') ? 0 : 1);"],
                project, settings)
            assert json.loads(manifest.read_bytes()) == inputs
            print(f"{label} {mode}: {elapsed:.3f}s", flush=True)
    print("Packagist lock, vendor and two-way offline cache handoff matched Composer 2.11.2")


if __name__ == "__main__":
    main()
