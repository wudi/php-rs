#!/usr/bin/env python3
"""Compare locked installs against official Composer, with isolated caches."""

import argparse
import hashlib
import os
from pathlib import Path
import shutil
import stat
import statistics
import subprocess
import sys
import tempfile
import time


def snapshot(root):
    entries = {}
    for path in root.rglob("*"):
        name = str(path.relative_to(root))
        if path.is_symlink():
            entries[name] = ("link", os.readlink(path))
        elif path.is_file():
            entries[name] = (
                hashlib.sha256(path.read_bytes()).hexdigest(),
                stat.S_IMODE(path.stat().st_mode),
            )
    return entries


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("project", type=Path)
    parser.add_argument("phar", type=Path)
    parser.add_argument("--php", default=shutil.which("php"))
    parser.add_argument("--php-rs", type=Path, default=Path("target/release/php-rs"))
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--no-dev", action="store_true")
    args = parser.parse_args()
    if args.runs < 1:
        parser.error("--runs must be positive")

    phar = args.phar.resolve(strict=True)
    commands = {
        "official": [args.php, str(phar)],
        "php-rs": [str(args.php_rs.resolve(strict=True)), "composer"],
    }
    flags = ["install", "--no-plugins", "--no-scripts", "--no-progress", "--no-interaction"]
    if args.no_dev:
        flags.append("--no-dev")

    inputs = {name: (args.project / name).read_bytes() for name in ("composer.json", "composer.lock")}
    env = {key: value for key, value in os.environ.items()
           if not key.startswith(("COMPOSER", "PHP_RS_COMPOSER"))}
    env.update(COMPOSER_ROOT_VERSION="1.0.0", PHP_RS_COMPOSER_PHAR=str(phar),
               PHP_RS_COMPOSER_PHP=args.php)
    modes = ("cold", "warm", "unchanged")
    results = {label: {mode: [] for mode in modes} for label in commands}
    with tempfile.TemporaryDirectory(prefix="php-rs-composer-bench-") as tmp:
        root = Path(tmp)
        env.update(COMPOSER_HOME=str(root / "home"), XDG_CACHE_HOME=str(root / "runtime"))
        subprocess.run([*commands["php-rs"], "--version"], env=env, check=True)
        for run in range(args.runs):
            snapshots = {}
            labels = list(commands)
            if run % 2:
                labels.reverse()
            for label in labels:
                project = root / label
                project.mkdir()
                for name, contents in inputs.items():
                    (project / name).write_bytes(contents)
                env["COMPOSER_CACHE_DIR"] = str(project / "cache")
                for mode in modes:
                    env["COMPOSER_DISABLE_NETWORK"] = "0" if mode == "cold" else "1"
                    start = time.perf_counter()
                    proc = subprocess.run([*commands[label], *flags], cwd=project, env=env,
                                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
                    elapsed = time.perf_counter() - start
                    if proc.returncode:
                        raise SystemExit(proc.stdout.decode(errors="replace"))
                    if label == "php-rs" and mode == "cold" and sys.platform == "darwin":
                        extracted = project / "cache/files/.php-rs-extracted-v1"
                        if not extracted.is_dir() or not any(extracted.iterdir()):
                            raise SystemExit("The fixture did not populate the extracted ZIP cache")
                    results[label][mode].append(elapsed)
                    print(f"{run + 1} {label:8} {mode:4} {elapsed:.3f}s", flush=True)
                    for name, contents in inputs.items():
                        assert (project / name).read_bytes() == contents, f"{label} changed {name}"
                    subprocess.run([args.php, "-r",
                                    'require "vendor/autoload.php";'
                                    'if (!class_exists("Composer\\InstalledVersions")) exit(1);'],
                                   cwd=project, check=True)
                    snapshots[label, mode] = snapshot(project / "vendor")
                    if mode == "cold":
                        shutil.rmtree(project / "vendor")
                shutil.rmtree(project)
            expected = snapshots["official", "cold"]
            for case, actual in snapshots.items():
                if actual != expected:
                    diff = sorted(key for key in expected.keys() | actual.keys()
                                  if expected.get(key) != actual.get(key))
                    raise SystemExit(f"{case}: {len(diff)} vendor differences: {diff[:20]}")
            print(f"Vendor parity verified for {len(expected)} files and symlinks", flush=True)

    for mode in modes:
        baseline, native = (statistics.median(results[label][mode]) for label in commands)
        print(f"{mode}: official {baseline:.3f}s, php-rs {native:.3f}s, speedup {baseline / native:.2f}x")


if __name__ == "__main__":
    main()
