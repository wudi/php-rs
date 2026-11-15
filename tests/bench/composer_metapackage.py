#!/usr/bin/env python3
"""Compare locked metapackage installs, updates and removal with Composer."""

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
    parser.add_argument("--php-rs", type=Path, default=Path("target/release/php-rs"))
    args = parser.parse_args()
    official = [args.php, str(args.phar.resolve(strict=True))]
    native = [str(args.php_rs.resolve(strict=True)), "composer"]
    version = subprocess.run([*official, "--version"], capture_output=True, text=True, check=True)
    assert "Composer version 2.11.2 " in version.stdout, version.stdout
    with tempfile.TemporaryDirectory(prefix="composer-metapackage-") as temp:
        verify(Path(temp).resolve(), official, native)


def verify(root, official, native):
    flags = ["--no-interaction", "--no-scripts", "--no-plugins"]
    env = {key: value for key, value in os.environ.items() if not key.startswith("COMPOSER")}
    env.update(COMPOSER_HOME=str(root / "home"), COMPOSER_ROOT_VERSION="1.0.0")
    oracle, candidate = root / "official", root / "rust"
    oracle.mkdir()
    candidate.mkdir()
    archive = root / "library.zip"
    with zipfile.ZipFile(archive, "w") as output:
        output.writestr("library/probe.php", "<?php define('FIXTURE_LIBRARY', true);")
    library = {
        "name": "fixture/library",
        "version": "1.0.0",
        "type": "library",
        "dist": {"type": "zip", "url": archive.as_uri()},
        "autoload": {"files": ["probe.php"]},
    }
    meta = {
        "name": "fixture/bundle",
        "version": "1.0.0",
        "type": "metapackage",
        "require": {"fixture/library": "1.0.0"},
        "provide": {"fixture/capability": "1.0.0"},
        "autoload": {"files": ["must-not-be-loaded.php"]},
        "bin": ["must-not-be-installed"],
    }

    def run(command, cwd):
        result = subprocess.run(command, cwd=cwd, env=env, capture_output=True, text=True)
        assert result.returncode == 0, (command, result.stdout, result.stderr)
        return result

    for required, meta_version in [
        ("fixture/bundle", "1.0.0"),
        ("fixture/bundle", "1.1.0"),
        ("fixture/bundle", "1.0.0"),
        ("fixture/library", None),
    ]:
        if meta_version:
            meta["version"] = meta_version
        else:
            for project in (oracle, candidate):
                unmanaged = project / "vendor/fixture/bundle"
                unmanaged.mkdir()
                (unmanaged / "local.txt").write_text("preserve this file")
        manifest = json.dumps({
            "name": "fixture/project",
            "scripts": {
                "pre-install-cmd": '@php -r "file_put_contents(\'pre-ran\', \'yes\');"',
                "post-install-cmd": '@php -r "file_put_contents(\'post-ran\', \'yes\');"',
            },
            "require": {required: meta_version or "1.0.0"},
            "repositories": [{"packagist.org": False},
                             {"type": "package", "package": [meta, library]}],
        })
        (oracle / "composer.json").write_text(manifest)
        run([*official, "update", "--no-install", "--no-audit", *flags], oracle)
        (candidate / "composer.json").write_text(manifest)
        lock = (oracle / "composer.lock").read_bytes()
        (candidate / "composer.lock").write_bytes(lock)

        dry_flags = ["install", "--dry-run", "--no-plugins", "--no-interaction", "--no-ansi"]
        previews = []
        for command, project in [(official, oracle), (native, candidate)]:
            vendor = project / "vendor"
            before = vendor_snapshot(vendor, True) if vendor.exists() else None
            verbosity = ["-v"] if meta_version == "1.1.0" else []
            result = run([*command, *dry_flags, *verbosity], project)
            previews.append([line for line in result.stderr.splitlines()
                             if not line.startswith("Dependency resolution completed in ")])
            assert (vendor_snapshot(vendor, True) if vendor.exists() else None) == before
            assert (project / "composer.lock").read_bytes() == lock
            assert not any((project / name).exists() for name in ("pre-ran", "post-ran"))
        assert previews[0] == previews[1], previews

        run([*official, "install", *flags], oracle)
        run([*native, "install", *flags], candidate)
        expected = vendor_snapshot(oracle / "vendor", True)
        assert vendor_snapshot(candidate / "vendor", True) == expected
        assert (candidate / "composer.lock").read_bytes() == lock
        package_path = candidate / "vendor/fixture/bundle"
        if meta_version:
            assert not package_path.exists()
        else:
            assert (package_path / "local.txt").read_text() == "preserve this file"

        repeat = run([*native, "install", *flags], candidate)
        assert "Nothing to install, update or remove" in repeat.stderr
        run([*official, "install", *flags], candidate)
        assert vendor_snapshot(candidate / "vendor", True) == expected

    fresh = root / "fresh"
    fresh.mkdir()
    custom = json.loads(manifest)
    custom["config"] = {"vendor-dir": "absent/vendor", "cache-dir": str(fresh / "cache")}
    (fresh / "composer.json").write_text(json.dumps(custom))
    (fresh / "composer.lock").write_bytes(lock)
    archive.unlink()
    run([*native, *dry_flags, "--download-only"], fresh)
    assert sorted(file.name for file in fresh.iterdir()) == ["composer.json", "composer.lock"]
    packages = []

    def add(name, kind="metapackage", *, requirement=None, provides=None, download=False):
        item = {"name": f"fixture/{name}", "type": kind, "version": "1.0.0"}
        if kind in ("composer-plugin", "composer-installer"):
            item["require"] = {"composer-plugin-api": "^2.0"}
            item["extra"] = {"class": "Fixture.Plugin", "plugin-modifies-downloads": download}
        if requirement:
            item.setdefault("require", {})[f"fixture/{requirement}"] = "1.0.0"
        if provides:
            item["provide"] = {f"fixture/{provides}": "1.0.0"}
        packages.append(item)

    add("download-bare", "composer-plugin", download=True)
    add("download-with-deps", "composer-plugin", requirement="virtual-adapter", download=True)
    add("adapter", requirement="deep", provides="virtual-adapter")
    add("deep")
    add("bare-installer", "composer-installer")
    add("plugin-with-deps", "composer-plugin", requirement="plugin-dependency")
    add("plugin-dependency")
    add("ordinary")
    add("z-ordinary")
    manifest = json.dumps({
        "name": "fixture/project",
        "require": {f"fixture/{name}": "1.0.0" for name in (
            "download-bare", "download-with-deps", "bare-installer", "plugin-with-deps", "ordinary", "z-ordinary", "adapter")},
        "repositories": [{"packagist.org": False}, {"type": "package", "package": packages}],
    })
    (oracle / "composer.json").write_text(manifest)
    run([*official, "update", "--no-install", "--no-audit", *flags], oracle)
    shutil.copyfile(oracle / "composer.json", candidate / "composer.json")
    shutil.copyfile(oracle / "composer.lock", candidate / "composer.lock")
    expected = run([*official, *dry_flags], oracle).stderr
    actual = run([*native, *dry_flags], candidate).stderr
    assert actual == expected, (expected, actual)
    assert [line.split()[2] for line in actual.splitlines() if line.startswith("  - Installing ")] == [
        "fixture/download-bare", "fixture/deep", "fixture/adapter", "fixture/download-with-deps",
        "fixture/bare-installer", "fixture/plugin-dependency", "fixture/plugin-with-deps",
        "fixture/ordinary", "fixture/z-ordinary",
    ]
    print("Metapackage install, update, removal, dry run, autoload and Composer handoff matched")


if __name__ == "__main__":
    main()
