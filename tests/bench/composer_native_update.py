#!/usr/bin/env python3
"""Compare native local-package lock resolution with Composer 2.11.2."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import zipfile

from composer_locked import vendor_snapshot


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("phar", type=Path)
    parser.add_argument("--php", default=shutil.which("php"))
    parser.add_argument("--php-rs", default=Path("target/release/php-rs"), type=Path)
    args = parser.parse_args()
    official = [args.php, str(args.phar.resolve(strict=True))]
    native = [str(args.php_rs.resolve(strict=True)), "composer"]
    with tempfile.TemporaryDirectory(prefix="composer-native-update-") as tmp:
        verify(Path(tmp).resolve(), official, native)


def verify(root, official, native):
    env = {key: value for key, value in os.environ.items() if not key.startswith("COMPOSER")}
    env.update(COMPOSER_HOME=str(root / "home"), COMPOSER_DISABLE_NETWORK="1")
    flags = ["--no-plugins", "--no-scripts", "--no-interaction", "--no-ansi"]

    def run(command, project, expected=0):
        result = subprocess.run(command, cwd=project, env=env, capture_output=True, text=True)
        assert result.returncode == expected, (command, result.stdout, result.stderr)
        return result.stdout

    assert "Composer version 2.11.2 " in run([*official, "--version"], root)
    archive = root / "package.zip"
    with zipfile.ZipFile(archive, "w") as stream:
        stream.writestr("fixture/payload.txt", "locked artifact")

    def package(name, version, **fields):
        return {"name": f"fixture/{name}", "version": version, "type": "metapackage", **fields}

    libraries = [
        package("application", "2.0.0", require={"fixture/core": "^2.0"}),
        package("application", "1.3.0", conflict={"php": "^8"}),
        package("application", "1.2.0", require={"fixture/core": "^1.0"}),
        package("application", "1.0.0", require={"fixture/core": "^1.0"}),
        package("core", "2.0.0", require={"php": ">=9"}),
        package("core", "1.1.0", require={"fixture/artifact": "1.0"}),
        package("core", "1.0.0", require={"fixture/artifact": "1.0"}),
        dict(package("artifact", "1.0.0"), type="library",
             dist={"type": "zip", "url": archive.as_uri()}),
        package("instrumentation", "1.0.0", require={"fixture/core": "^1.0"}),
        package("instrumentation", "1.1.0-beta1", require={"fixture/core": "^1.0"}),
        package("provider", "1.0.0", provide={"fixture/capability": "1.0"}),
        package("consumer", "1.0.0", require={"fixture/capability": "1.0"}),
    ]
    base = {
        "name": "fixture/root",
        "require": {"php": "^8", "fixture/application": "*", "fixture/consumer": "1.0",
                    "fixture/provider": "^1"},
        "require-dev": {"fixture/instrumentation": "^1@beta"},
        "config": {"platform": {"php": "8.5.0"}},
        "repositories": [{"packagist.org": False}, {"type": "package", "package": libraries}],
    }
    for index, options in enumerate(([], ["--prefer-lowest"], ["--prefer-stable"])):
        locks = []
        for label, command in (("official", official), ("rust", native)):
            project = root / f"{index}-{label}"
            project.mkdir()
            manifest = project / "composer.json"
            manifest.write_text(json.dumps(base))
            original = manifest.read_bytes()
            lock = project / "composer.lock"
            update = [*command, "update", "--no-install", "--no-audit", *flags, *options]
            run([*update, "--dry-run"], project)
            assert not lock.exists()
            run(update, project)
            before = lock.read_bytes()
            assert manifest.read_bytes() == original
            assert not (project / "vendor").exists()
            run(update, project)
            assert lock.read_bytes() == before
            locks.append(json.loads(before))

            for conflicts in ({"fixture/artifact": "*"}, {"php": "^8"}):
                manifest.write_text(json.dumps(dict(base, conflict=conflicts)))
                run(update, project, expected=2)
                assert lock.read_bytes() == before
            manifest.write_bytes(original)

            if label == "rust":
                run([*official, "install", *flags], project)
                assert (project / "vendor/fixture/artifact/payload.txt").read_text() == "locked artifact"
                assert lock.read_bytes() == before
        assert locks[0] == locks[1], (options, locks)

    for canonical in (True, False):
        manifest = {
            "name": "fixture/root",
            "require": {"fixture/ranked": "^1"},
            "repositories": {
                "first": {"type": "package", "canonical": canonical,
                          "package": package("ranked", "1.0.0")},
                "second": {"type": "package", "package": package("ranked", "1.1.0")},
                "packagist.org": False,
            },
        }
        results = []
        for label, command in (("official", official), ("rust", native)):
            project = root / f"repositories-{canonical}-{label}"
            project.mkdir()
            (project / "composer.json").write_text(json.dumps(manifest))
            run([*command, "update", "--no-install", "--no-audit", *flags], project)
            results.append(json.loads((project / "composer.lock").read_bytes()))
        assert results[0] == results[1]
        assert results[1]["packages"][0]["version"] == ("1.0.0" if canonical else "1.1.0")

    verify_install_update(root, official, native, run, flags, base)
    print("Local package resolution, platform backtracking, virtual links, dev locks, policy and official install matched")


def verify_install_update(root, official, native, run, flags, base):
    manifest = dict(base, scripts={
        "pre-update-cmd": ["@putenv NATIVE_UPDATE_FIXTURE=shared", "@php hook.php pre-update"],
        "pre-install-cmd": "@php hook.php pre-install",
        "pre-autoload-dump": "@php hook.php pre-autoload",
        "post-autoload-dump": "@php hook.php post-autoload",
        "post-update-cmd": "@php hook.php post-update",
        "post-install-cmd": "@php hook.php post-install",
    })
    hook = """<?php file_put_contents('events', $argv[1].':'.getenv('NATIVE_UPDATE_FIXTURE')
        .':'.getenv('COMPOSER_DEV_MODE').PHP_EOL, FILE_APPEND);"""
    script_flags = [flag for flag in flags if flag != "--no-scripts"]
    projects = []
    for label, command in (("official", official), ("rust", native)):
        project = root / f"update-install-{label}"
        project.mkdir()
        (project / "hook.php").write_text(hook)
        projects.append((project, command))

    for index, (action, extra, lock_enabled, development) in enumerate([
        ("update", ["--dry-run"], True, True),
        ("update", [], True, True),
        ("update", ["--no-dev", "--optimize-autoloader"], True, False),
        ("install", [], True, True),
        ("update", [], False, True),
    ]):
        snapshots = []
        for project, command in projects:
            lock = project / "composer.lock"
            events = project / "events"
            events.unlink(missing_ok=True)
            current = json.loads(json.dumps(manifest))
            current["config"]["lock"] = lock_enabled
            if index == 2:
                current["require"]["fixture/application"] = "1.0.0"
            if action == "install" or not lock_enabled:
                lock.unlink(missing_ok=True)
            (project / "composer.json").write_text(json.dumps(current))
            run([*command, action, *script_flags, *extra], project)
            if "--dry-run" in extra:
                assert not lock.exists()
                assert not events.exists()
                assert not (project / "vendor").exists()
                continue
            assert lock.exists() == lock_enabled
            assert (project / "vendor/fixture/artifact/payload.txt").read_text() == "locked artifact"
            installed = project / "vendor/composer/installed.json"
            assert json.loads(installed.read_bytes())["dev"] == development
            expected = ["pre-update", "pre-autoload", "post-autoload", "post-update"]
            assert events.read_text().splitlines() == [
                f"{event}:shared:{int(development)}" for event in expected
            ]
            snapshots.append((json.loads(lock.read_bytes()) if lock.exists() else None,
                              vendor_snapshot(project / "vendor", True)))
        if snapshots:
            assert snapshots[0] == snapshots[1], (action, extra)

    print("Update-and-install, lockless install, disabled lock writing and script events matched")


if __name__ == "__main__":
    main()
