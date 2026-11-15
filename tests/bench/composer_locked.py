#!/usr/bin/env python3
"""Compare native locked installs and cache handoff with official Composer."""

import argparse
import json
import os
from pathlib import Path
import shutil
from statistics import median
import subprocess
import tempfile
import time

from composer_install import snapshot


def vendor_snapshot(vendor, with_autoloader):
    entries = snapshot(vendor)
    if with_autoloader:
        # Each implementation emits its own loader bootstrap. Compare the
        # remaining files, including class maps and platform checks, exactly.
        for name in ("autoload.php", "composer/autoload_real.php", "composer/autoload_static.php"):
            entries.pop(name, None)
    # The inventory format is compatible JSON. Whitespace and key order
    # can differ between the Rust serializer and Composer's serializer.
    inventory = vendor / "composer/installed.json"
    data = json.loads(inventory.read_bytes())
    entries["composer/installed.json"] = (data, entries["composer/installed.json"][1])
    return entries


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("project", type=Path)
    parser.add_argument("phar", type=Path)
    parser.add_argument("--php", default=shutil.which("php"))
    parser.add_argument("--php-rs", type=Path, default=Path("target/release/php-rs"))
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--no-dev", action="store_true")
    parser.add_argument("--with-autoloader", action="store_true")
    parser.add_argument("--optimize-autoloader", action="store_true",
                        help="generate optimized PSR class maps in both implementations")
    parser.add_argument("--require-extracted-cache", action="store_true",
                        help="verify that Rust restores a cached extraction during warm reinstallation")
    args = parser.parse_args()
    args.with_autoloader |= args.optimize_autoloader
    if args.runs < 1:
        parser.error("--runs must be positive")

    commands = {
        "official": [args.php, str(args.phar.resolve(strict=True))],
        "rust": [str(args.php_rs.resolve(strict=True)), "composer"],
    }
    inputs = {name: (args.project / name).read_bytes()
              for name in ("composer.json", "composer.lock")}
    flags = ["install", "--no-plugins", "--no-scripts",
             "--no-progress", "--no-interaction"]
    if not args.with_autoloader:
        flags.append("--no-autoloader")
    if args.optimize_autoloader:
        flags.append("--optimize-autoloader")
    if args.no_dev:
        flags.append("--no-dev")
    base_env = {key: value for key, value in os.environ.items()
                if not key.startswith(("COMPOSER", "PHP_RS_COMPOSER"))}
    timings = {(name, mode): [] for name in commands for mode in ("cold", "warm")}
    expected = None
    for run in range(args.runs):
        with tempfile.TemporaryDirectory(prefix="composer-locked-bench-") as tmp:
            root = Path(tmp)
            writers = list(commands)
            if run % 2:
                writers.reverse()
            for writer in writers:
                reader = next(label for label in commands if label != writer)
                dist_cache = root / f"{writer}-cache"
                for label, mode in ((writer, "cold"), (writer, "warm"), (reader, "handoff")):
                    project = root / f"{writer}-{label}-{mode}"
                    if args.with_autoloader:
                        shutil.copytree(args.project, project, symlinks=True,
                                        ignore=shutil.ignore_patterns("vendor", ".git"))
                    else:
                        project.mkdir()
                    for name, data in inputs.items():
                        (project / name).write_bytes(data)
                    env = base_env | {
                        "COMPOSER_HOME": str(root / "home"),
                        "COMPOSER_CACHE_FILES_DIR": str(dist_cache),
                        "COMPOSER_DISABLE_NETWORK": "0" if mode == "cold" else "1",
                        "COMPOSER_ROOT_VERSION": "1.0.0",
                    }
                    start = time.perf_counter()
                    result = subprocess.run(
                        [*commands[label], *flags], cwd=project, env=env,
                        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=300,
                    )
                    elapsed = time.perf_counter() - start
                    if result.returncode:
                        raise SystemExit(f"{label} {mode} exited {result.returncode}\n"
                                         + result.stdout.decode(errors="replace"))
                    if (args.require_extracted_cache and label == "rust" and mode == "warm"
                            and b"Restoring cached archive" not in result.stdout):
                        raise SystemExit("Rust did not restore an extracted ZIP tree")
                    if args.with_autoloader:
                        subprocess.run(
                            [args.php, "-r", "$loader = require 'vendor/autoload.php'; "
                             "exit($loader instanceof Composer\\Autoload\\ClassLoader "
                             "&& class_exists('Composer\\InstalledVersions') ? 0 : 1);"],
                            cwd=project, env=env, check=True, timeout=30,
                        )
                    current = vendor_snapshot(project / "vendor", args.with_autoloader)
                    if expected is None:
                        expected = current
                    differences = [entry for entry in expected.keys() | current.keys()
                                   if expected.get(entry) != current.get(entry)]
                    if differences:
                        raise SystemExit(f"{label} {mode} vendor differences: {sorted(differences)[:20]}")
                    for name, data in inputs.items():
                        assert (project / name).read_bytes() == data, f"{label} changed {name}"
                    if mode != "handoff":
                        timings[label, mode].append(elapsed)
                    print(f"{run + 1} {label:8} {mode:7} {elapsed:.3f}s (cache from {writer})", flush=True)
                    shutil.rmtree(project)
                if not any(dist_cache.rglob("*.zip")):
                    raise SystemExit(f"{writer} did not populate the ZIP cache")
    print(f"Vendor parity verified for {len(expected)} entries")
    for mode in ("cold", "warm"):
        reference, native = (median(timings[label, mode]) for label in commands)
        print(f"{mode}: official {reference:.3f}s, Rust {native:.3f}s, speedup {reference/native:.2f}x")


if __name__ == "__main__":
    main()
