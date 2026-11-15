#!/usr/bin/env python3
"""Compare locked installs against official Composer, with isolated caches."""

import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
import re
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
        mode = path.lstat().st_mode
        if stat.S_ISLNK(mode):
            entries[name] = ("link", os.readlink(path))
        elif stat.S_ISDIR(mode):
            entries[name] = ("directory", stat.S_IMODE(mode))
        elif stat.S_ISREG(mode):
            entries[name] = (
                hashlib.sha256(path.read_bytes()).hexdigest(),
                stat.S_IMODE(mode),
            )
        else:
            raise ValueError(f"Unexpected vendor entry type: {path}")
    return entries


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("project", type=Path)
    parser.add_argument("phar", type=Path)
    parser.add_argument("--php", default=shutil.which("php"))
    parser.add_argument("--php-rs", type=Path, default=Path("target/release/php-rs"))
    parser.add_argument("--baseline-php-rs", type=Path,
                        help="compare a previous php-rs build in the same rounds")
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--unchanged-only", action="store_true",
                        help="copy the fixture's installed vendor tree and run only offline repeat installs")
    parser.add_argument("--parallel-processes", type=int, choices=range(1, 51),
                        metavar="1-50", help="set Composer's extraction subprocess limit for all runtimes")
    parser.add_argument("--php-rs-parallel-processes", type=int, choices=range(1, 51),
                        metavar="1-50", help="override the limit for the current php-rs build")
    parser.add_argument("--warm-projects", type=int, default=1,
                        help="number of projects to reinstall concurrently from the same warm cache")
    parser.add_argument("--gc-before-warm", action="store_true",
                        help="run Composer cache GC with a quota equal to the archive size before the warm run")
    parser.add_argument("--separate-dist-cache", action="store_true",
                        help="use an explicit archive cache outside the main cache, with a trailing slash")
    parser.add_argument("--no-dev", action="store_true")
    parser.add_argument("--optimize-autoloader", action="store_true",
                        help="include optimized classmap generation in each timed install")
    parser.add_argument("--with-plugins", action="store_true",
                        help="copy the project and enable its configured Composer plugins")
    parser.add_argument("--with-scripts", action="store_true",
                        help="run the trusted project’s root scripts and enable its configured plugins")
    parser.add_argument("--seed-cache", type=Path,
                        help="start from a Composer dist cache and measure archive-cache installs offline")
    parser.add_argument("--include-vm", action="store_true",
                        help="also run the php-rs Composer bridge on the php-rs VM")
    parser.add_argument("--native-classmap", action="store_true",
                        help="enable the experimental native cleaner for VM installs")
    parser.add_argument("--native-schema", action="store_true",
                        help="add a VM run with experimental native manifest validation")
    parser.add_argument("--include-upstream", action="store_true",
                        help="also run the official PHAR through the php-rs launcher")
    args = parser.parse_args()
    if args.native_classmap and not args.include_vm:
        parser.error("--native-classmap requires --include-vm")
    if args.native_schema and not args.include_vm:
        parser.error("--native-schema requires --include-vm")
    if args.runs < 1:
        parser.error("--runs must be positive")
    if args.gc_before_warm and (args.with_plugins or args.with_scripts):
        parser.error("--gc-before-warm requires the isolated project fixture")
    if args.warm_projects < 1:
        parser.error("--warm-projects must be positive")

    if args.unchanged_only:
        if args.gc_before_warm or args.warm_projects != 1:
            parser.error("--unchanged-only cannot use warm reinstall options")
        vendor = args.project / "vendor"
        if vendor.is_symlink() or (vendor / "composer").is_symlink():
            parser.error("--unchanged-only requires local vendor and vendor/composer directories")
        if not (vendor / "composer/installed.json").is_file():
            parser.error("--unchanged-only requires an installed vendor tree in the fixture")

    phar = args.phar.resolve(strict=True)
    commands = {
        "official": [args.php, str(phar)],
        "php-rs": [str(args.php_rs.resolve(strict=True)), "composer"],
    }
    if args.include_vm:
        commands["php-rs-vm"] = commands["php-rs"]
    if args.native_schema:
        commands["php-rs-schema-vm"] = commands["php-rs"]
    if args.include_upstream:
        commands["php-rs-upstream"] = commands["php-rs"]
    if args.baseline_php_rs is not None:
        commands["baseline-php-rs"] = [str(args.baseline_php_rs.resolve(strict=True)), "composer"]
        if args.include_vm:
            commands["baseline-php-rs-vm"] = commands["baseline-php-rs"]
    label_width = max(8, max(map(len, commands)))
    with_plugins = args.with_plugins or args.with_scripts
    flags = ["install", "--no-progress", "--no-interaction"]
    if not args.with_scripts:
        flags.append("--no-scripts")
    if not with_plugins:
        flags.append("--no-plugins")
    if args.no_dev:
        flags.append("--no-dev")
    if args.optimize_autoloader:
        flags.append("--optimize-autoloader")

    inputs = {name: (args.project / name).read_bytes() for name in ("composer.json", "composer.lock")}
    env = {key: value for key, value in os.environ.items()
           if not key.startswith(("COMPOSER", "PHP_RS_COMPOSER"))}
    env.update(COMPOSER_ROOT_VERSION="1.0.0", PHP_RS_COMPOSER_PHAR=str(phar),
               PHP_RS_COMPOSER_PHP=args.php)
    if args.parallel_processes is not None:
        env["COMPOSER_MAX_PARALLEL_PROCESSES"] = str(args.parallel_processes)
    first_mode = "cold" if args.seed_cache is None else "archive-cache"
    modes = ("unchanged",) if args.unchanged_only else (first_mode, "warm", "unchanged")
    results = {label: {mode: [] for mode in modes} for label in commands}
    with tempfile.TemporaryDirectory(prefix="php-rs-composer-bench-") as tmp:
        root = Path(tmp)
        env.update(COMPOSER_HOME=str(root / "home"), XDG_CACHE_HOME=str(root / "runtime"))
        subprocess.run([*commands["php-rs"], "--version"], env=env, check=True)
        subprocess.run([*commands["php-rs"], "install", "--help"], env=env,
                       cwd=root, stdout=subprocess.DEVNULL, check=True)
        for run in range(args.runs):
            snapshots = {}
            unchanged_outputs = {}
            labels = list(commands)
            if run % 2:
                labels.reverse()
            for label in labels:
                install_env = env.copy()
                current_build = label in ("php-rs", "php-rs-vm", "php-rs-schema-vm")
                if args.php_rs_parallel_processes is not None and current_build:
                    install_env["COMPOSER_MAX_PARALLEL_PROCESSES"] = str(args.php_rs_parallel_processes)
                if label.endswith("-vm"):
                    install_env["PHP_RS_COMPOSER_PHP"] = commands[label][0]
                    if args.native_classmap:
                        install_env["PHP_RS_COMPOSER_NATIVE_CLASSMAP"] = "1"
                if label == "php-rs-schema-vm":
                    install_env["PHP_RS_COMPOSER_NATIVE_SCHEMA"] = "1"
                if label == "php-rs-upstream":
                    install_env["PHP_RS_COMPOSER_UPSTREAM"] = "1"
                project = root / label
                if with_plugins or args.unchanged_only:
                    excluded = (".git",) if args.unchanged_only else (".git", "vendor")
                    shutil.copytree(args.project, project, symlinks=True,
                                    ignore=shutil.ignore_patterns(*excluded))
                else:
                    project.mkdir()
                    for name, contents in inputs.items():
                        (project / name).write_bytes(contents)
                warm_projects = [project]
                for index in range(1, args.warm_projects):
                    replica = root / f"{label}-warm-{index}"
                    shutil.copytree(project, replica, symlinks=True)
                    warm_projects.append(replica)
                cache = root / f"{label}-cache"
                if args.seed_cache is not None:
                    shutil.copytree(args.seed_cache, cache,
                                    ignore=shutil.ignore_patterns("*.php-rs-extracted-v*"))
                install_env["COMPOSER_CACHE_DIR"] = str(cache)
                archives = cache / "files"
                if args.separate_dist_cache:
                    dist_cache = root / f"{label}-archives"
                    if archives.exists():
                        archives.rename(dist_cache)
                    archives = dist_cache
                    install_env["COMPOSER_CACHE_FILES_DIR"] = str(archives) + "/"
                extracted = archives.with_name(archives.name + ".php-rs-extracted-v2")
                for mode in modes:
                    install_env["COMPOSER_DISABLE_NETWORK"] = "0" if mode == "cold" else "1"
                    if mode == "warm" and args.gc_before_warm:
                        # Size the quota for Composer's archives, excluding any
                        # auxiliary cache that an older php-rs placed inside it.
                        sizes = {
                            path: path.stat().st_size
                            for package_dir in archives.iterdir()
                            if package_dir.is_dir() and not package_dir.name.startswith(".")
                            for path in package_dir.rglob("*") if path.is_file()
                        }
                        if not sizes:
                            raise SystemExit("The fixture did not populate the archive cache")
                        gc_home = root / "gc-home"
                        gc_home.mkdir(exist_ok=True)
                        (gc_home / "config.json").write_text(json.dumps({
                            "config": {"cache-files-maxsize": sum(sizes.values())},
                        }))
                        subprocess.run([*commands["official"], "clear-cache", "--gc", "--no-plugins"],
                                       cwd=project, env=install_env | {"COMPOSER_HOME": str(gc_home)},
                                       capture_output=True, check=True, timeout=60)
                        missing = [path for path in sizes if not path.is_file()]
                        if missing:
                            raise SystemExit(f"{label}: archive GC removed {len(missing)} in-quota files")
                    active_projects = warm_projects if mode == "warm" else [project]

                    def install(directory):
                        proc = subprocess.run([*commands[label], *flags], cwd=directory, env=install_env,
                                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=300)
                        if proc.returncode:
                            raise SystemExit(f"{directory.name} {mode} exited {proc.returncode}\n"
                                             + proc.stdout.decode(errors="replace"))
                        return proc.stdout

                    if len(active_projects) == 1:
                        start = time.perf_counter()
                        output = install(project)
                        elapsed = time.perf_counter() - start
                        if mode == "unchanged" and not with_plugins:
                            unchanged_outputs[label] = output
                    else:
                        with ThreadPoolExecutor(max_workers=len(active_projects)) as pool:
                            start = time.perf_counter()
                            list(pool.map(install, active_projects))
                            elapsed = time.perf_counter() - start
                    if (not with_plugins and current_build
                            and mode == first_mode and sys.platform == "darwin"):
                        if not extracted.is_dir() or not any(
                            re.fullmatch(r"[0-7]{3}-[0-9a-f]{64}", entry.name)
                            and not entry.is_symlink() and entry.is_dir()
                            for entry in extracted.iterdir()
                        ):
                            raise SystemExit("The fixture did not populate the extracted ZIP cache")
                    results[label][mode].append(elapsed)
                    print(f"{run + 1} {label:{label_width}} {mode:4} {elapsed:.3f}s", flush=True)
                    for index, directory in enumerate(active_projects):
                        for name, contents in inputs.items():
                            assert (directory / name).read_bytes() == contents, f"{label} changed {name}"
                        subprocess.run([args.php, "-r",
                                        'require "vendor/autoload.php";'
                                        'if (!class_exists("Composer\\InstalledVersions")) exit(1);'],
                                       cwd=directory, check=True)
                        snapshots[label, mode, index] = snapshot(directory / "vendor")
                    if mode == first_mode:
                        shutil.rmtree(project / "vendor")
                for directory in warm_projects:
                    shutil.rmtree(directory)
                if cache.exists():
                    shutil.rmtree(cache)
                if args.separate_dist_cache:
                    for directory in (archives, extracted):
                        if directory.exists():
                            shutil.rmtree(directory)
            expected = snapshots["official", modes[0], 0]
            if unchanged_outputs:
                official_output = unchanged_outputs.pop("official")
                for label, output in unchanged_outputs.items():
                    if output != official_output:
                        raise SystemExit(f"{label}: unchanged install output differs\n"
                                         f"official: {official_output!r}\n{label}: {output!r}")
                print("Unchanged install output matched official Composer", flush=True)
            for case, actual in snapshots.items():
                baseline = snapshots["official", case[1], case[2]] if args.with_scripts else expected
                if actual != baseline:
                    diff = sorted(key for key in baseline.keys() | actual.keys()
                                  if baseline.get(key) != actual.get(key))
                    raise SystemExit(f"{case}: {len(diff)} vendor differences: {diff[:20]}")
            print(f"Vendor parity verified for {len(expected)} files, directories, and symlinks", flush=True)

    for mode in modes:
        baseline = statistics.median(results["official"][mode])
        for label in commands:
            if label == "official":
                continue
            elapsed = statistics.median(results[label][mode])
            print(f"{mode}: official {baseline:.3f}s, {label} {elapsed:.3f}s, speedup {baseline / elapsed:.2f}x")


if __name__ == "__main__":
    main()
