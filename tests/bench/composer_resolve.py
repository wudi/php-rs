#!/usr/bin/env python3
"""Benchmark Composer lock generation and a transitive partial update offline."""

import argparse
import json
import os
from pathlib import Path
import shutil
from statistics import median
import subprocess
import tempfile
import time


def fixture(count, branch_aliases=False):
    names = [f"fixture/package-{i:03}" for i in range(count)]
    packages = []
    for i, name in enumerate(names):
        for minor in range(8):
            package = {"name": name, "version": f"1.{minor}.0", "type": "metapackage"}
            if i + 1 < count:
                package["require"] = {names[i + 1]: f"~1.{minor}.0"}
            packages.append(package)
        if branch_aliases:
            packages.append({
                "name": name,
                "version": "dev-main",
                "type": "metapackage",
                "extra": {"branch-alias": {"dev-main": "1.8.x-dev"}},
            })
    manifest = {
        "name": "fixture/root",
        "require": {names[0]: "^1.0"},
        "repositories": [{"packagist.org": False}, {"type": "package", "package": packages}],
    }
    return names, manifest


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("phar", type=Path)
    parser.add_argument("--php", default=shutil.which("php"))
    parser.add_argument("--php-rs", type=Path, default=Path("target/release/php-rs"))
    parser.add_argument("--include-vm", action="store_true",
                        help="also check the php-rs VM; resolver divergences fail the run")
    parser.add_argument("--include-direct-vm", action="store_true",
                        help="also run the official PHAR directly on the php-rs VM")
    parser.add_argument("--native-schema", action="store_true",
                        help="enable experimental native manifest validation for VM runs")
    parser.add_argument("--package-index", action="store_true",
                        help="enable the experimental package-repository index for VM runs")
    parser.add_argument("--branch-aliases", action="store_true",
                        help="add a dev branch alias to each inline package")
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--packages", type=int, default=120)
    args = parser.parse_args()
    if args.native_schema and not (args.include_vm or args.include_direct_vm):
        parser.error("--native-schema requires a VM run")
    if args.package_index and not (args.include_vm or args.include_direct_vm):
        parser.error("--package-index requires a VM run")
    if args.runs < 1 or args.packages < 2:
        parser.error("use at least one run and two packages")

    phar = str(args.phar.resolve(strict=True))
    binary = str(args.php_rs.resolve(strict=True))
    commands = [
        ("official", [args.php, phar], args.php),
        ("php-rs", [binary, "composer"], args.php),
    ]
    if args.include_vm:
        commands.append(("php-rs-vm", [binary, "composer"], binary))
    if args.include_direct_vm:
        commands.append(("direct-vm", [binary, phar], binary))
    modes = ("full", "partial")
    names, manifest = fixture(args.packages, args.branch_aliases)
    full = json.dumps(manifest).encode()
    manifest["require"][names[0]] = "~1.3.0"
    partial = json.dumps(manifest).encode()
    flags = ["--no-install", "--no-audit", "--no-plugins", "--no-scripts", "--no-interaction"]
    env = {key: value for key, value in os.environ.items()
           if not key.startswith(("COMPOSER", "PHP_RS_COMPOSER"))}
    env.update(COMPOSER_ROOT_VERSION="1.0.0", COMPOSER_DISABLE_NETWORK="1",
               PHP_RS_COMPOSER_PHAR=phar)
    timings = {(label, mode): [] for label, _, _ in commands for mode in modes}
    expected = {}
    expected_output = {}
    with tempfile.TemporaryDirectory(prefix="composer-resolve-") as tmp:
        project = Path(tmp)
        env.update(COMPOSER_HOME=str(project / "home"),
                   COMPOSER_CACHE_DIR=str(project / "cache"),
                   XDG_CACHE_HOME=str(project / "runtime"))
        subprocess.run([binary, "composer", "--version"], cwd=project, env=env,
                       check=True, capture_output=True, timeout=60)
        lock = project / "composer.lock"
        config = project / "composer.json"
        for run in range(args.runs):
            offset = run % len(commands)
            for label, command, runtime in commands[offset:] + commands[:offset]:
                env["PHP_RS_COMPOSER_PHP"] = runtime
                if args.native_schema and label in ("php-rs-vm", "direct-vm"):
                    env["PHP_RS_COMPOSER_NATIVE_SCHEMA"] = "1"
                else:
                    env.pop("PHP_RS_COMPOSER_NATIVE_SCHEMA", None)
                if args.package_index and label in ("php-rs-vm", "direct-vm"):
                    env["PHP_RS_COMPOSER_PACKAGE_INDEX"] = "1"
                else:
                    env.pop("PHP_RS_COMPOSER_PACKAGE_INDEX", None)
                lock.unlink(missing_ok=True)
                for mode, manifest_bytes, options, version in (
                    ("full", full, [], "1.7.0"),
                    ("partial", partial, [names[0], "--with-all-dependencies"], "1.3.0"),
                ):
                    config.write_bytes(manifest_bytes)
                    start = time.perf_counter()
                    result = subprocess.run([*command, "update", *options, *flags], cwd=project,
                                            env=env, capture_output=True, timeout=60)
                    elapsed = time.perf_counter() - start
                    if result.returncode:
                        raise SystemExit(f"{label} {mode} exited {result.returncode}\n"
                                         + result.stderr.decode(errors="replace"))
                    output = (result.stdout, result.stderr)
                    assert output == expected_output.setdefault(mode, output), (label, mode, output)
                    actual = lock.read_bytes()
                    assert actual == expected.setdefault(mode, actual), (label, mode)
                    installed = {p["name"]: p["version"] for p in json.loads(actual)["packages"]}
                    assert installed == dict.fromkeys(names, version), (label, mode)
                    assert config.read_bytes() == manifest_bytes, (label, mode)
                    timings[label, mode].append(elapsed)
                    print(f"{run + 1} {label:10} {mode:7} {elapsed:.3f}s", flush=True)
    for mode in modes:
        for label, _, _ in commands:
            print(f"{mode} {label}: median {median(timings[label, mode]):.3f}s")


if __name__ == "__main__":
    main()
