#!/usr/bin/env python3
"""Compare Composer resolution, plugin activation, scripts and failure recovery."""

import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import zipfile

from composer_install import snapshot


PLUGIN = r"""<?php
namespace Fixture;

final class Plugin implements \Composer\Plugin\PluginInterface
{
    public function activate(\Composer\Composer $composer, \Composer\IO\IOInterface $io): void
    {
        file_put_contents('events.log', "activate\n", FILE_APPEND);
    }

    public function deactivate(\Composer\Composer $composer, \Composer\IO\IOInterface $io): void {}
    public function uninstall(\Composer\Composer $composer, \Composer\IO\IOInterface $io): void {}
}
"""


def check_source_install(root, project, commands, env, flags):
    # Composer treats file:// Git sources as remote when offline mode is set.
    env = dict(env, COMPOSER_DISABLE_NETWORK="0")
    source = root / "source"
    source.mkdir()

    def git(*args, cwd=source):
        return subprocess.check_output(["git", *args], cwd=cwd, env=env).strip()

    git("init", "-q")
    (source / "payload.php").write_text("<?php return 42;")
    git("add", "payload.php")
    git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
        "-c", "commit.gpgsign=false", "commit", "-qm", "Fixture")
    reference = git("rev-parse", "HEAD").decode()
    package = {
        "name": "fixture/source", "version": "1.0.0",
        "source": {"type": "git", "url": source.as_uri(), "reference": reference},
    }
    manifest = {
        "name": "fixture/project", "require": {"fixture/source": "1.0.0"},
        "repositories": [{"packagist.org": False}, {"type": "package", "package": package}],
    }
    config = project / "composer.json"
    config.write_text(json.dumps(manifest))
    lock = project / "composer.lock"
    lock.unlink()
    official, runtime = commands[0][1:]
    env["PHP_RS_COMPOSER_PHP"] = runtime
    subprocess.run([*official, "update", "--no-install", "--no-audit", *flags],
                   cwd=project, env=env, capture_output=True, check=True)
    lock_bytes = lock.read_bytes()
    assert json.loads(lock_bytes)["packages"][0]["source"]["reference"] == reference
    expected = None
    for label, command, runtime in commands:
        env["PHP_RS_COMPOSER_PHP"] = runtime
        result = subprocess.run([*command, "install", "--prefer-source", *flags],
                                cwd=project, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        if result.returncode:
            raise SystemExit(f"{label}: {result.stdout.decode(errors='replace')}")
        vendor = project / "vendor"
        checkout = vendor / "fixture/source"
        assert git("rev-parse", "HEAD", cwd=checkout).decode() == reference, label
        assert not git("status", "--porcelain", cwd=checkout), label
        assert lock.read_bytes() == lock_bytes, label
        actual = {name: entry for name, entry in snapshot(vendor).items()
                  if ".git" not in Path(name).parts}
        if expected is None:
            expected = actual
        assert actual == expected, label
        # The official CLI can take over the installed repository unchanged.
        subprocess.run([*official, "install", "--prefer-source", *flags],
                       cwd=project, env=env, capture_output=True, check=True)
        assert lock.read_bytes() == lock_bytes, label
        shutil.rmtree(vendor)
        print(f"{label}: source checkout and official handoff matched")


def check_corrupt_zip(root, official, binary, env, flags):
    project = root / "corrupt-zip"
    project.mkdir()
    archive = root / "asset.zip"
    payload = b"x" * (5 * 1024 * 1024)
    with zipfile.ZipFile(archive, "w") as fixture:
        fixture.writestr("asset", payload)
    good_zip = archive.read_bytes()
    bad_crc = bytearray(good_zip)
    bad_crc[len(good_zip) // 2] ^= 1
    package = {
        "name": "fixture/asset", "version": "1.0.0",
        "dist": {"type": "zip", "url": archive.as_uri()},
    }
    manifest = {
        "name": "fixture/project", "require": {"fixture/asset": "1.0.0"},
        "repositories": [{"packagist.org": False}, {"type": "package", "package": package}],
    }
    config = project / "composer.json"
    config.write_text(json.dumps(manifest))
    manifest_bytes = config.read_bytes()
    cache = root / "corrupt-cache"
    env = dict(env, COMPOSER_CACHE_DIR=str(cache), PHP_RS_COMPOSER_PHP=official[0])
    flags = [*flags, "--no-scripts", "--no-plugins", "--no-ansi"]
    subprocess.run([*official, "update", "--no-install", "--no-audit", *flags],
                   cwd=project, env=env, capture_output=True, check=True, timeout=30)
    lock = project / "composer.lock"
    lock_bytes = lock.read_bytes()

    def install(command, data, fresh_cache=True):
        archive.write_bytes(data)
        shutil.rmtree(project / "vendor", ignore_errors=True)
        if fresh_cache:
            shutil.rmtree(cache, ignore_errors=True)
        result = subprocess.run([*command, "install", *flags], cwd=project,
                                env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=30)
        assert config.read_bytes() == manifest_bytes
        assert lock.read_bytes() == lock_bytes
        return result

    def diagnostics(result):
        # Symfony can wrap a temporary path in the middle of its name.
        output = re.sub(rb"(?<=\S)[ \t]*\n[ \t]+(?=\S)", b"", result.stdout)
        output = re.sub(rb"(?<=tmp-)[a-f0-9]{16,}", b"<id>", output)
        return re.sub(rb"(?<=vendor/composer/)[a-f0-9]{8}(?=[/\s])", b"<dir>", output)

    integrated = [binary, "composer"]
    for kind, data in (("truncated ZIP", good_zip[:-22]), ("bad CRC", bad_crc)):
        expected = install(official, data)
        actual = install(integrated, data)
        assert expected.returncode != 0 and actual.returncode == expected.returncode, (kind, actual.stdout)
        assert diagnostics(actual) == diagnostics(expected), (kind, actual.stdout, expected.stdout)
        assert not (cache / "files.php-rs-extracted-v2").exists()
        print(f"{kind}: matching failure and no extracted cache entry")

    result = install(integrated, good_zip, fresh_cache=False)
    assert result.returncode == 0, result.stdout
    assert (project / "vendor" / "fixture" / "asset" / "asset").read_bytes() == payload
    print("valid ZIP: retry installed the locked package")

    # Fill the worker's queue, discard a rejected extraction, then submit
    # another job. The discard must free a slot without sending a reply.
    def request(mode, token):
        return b"\0".join((mode, os.fsencode(archive), b"", token, b""))

    requests = b"".join(request(b"hash-start", str(i).encode()) for i in range(5))
    requests += request(b"hash-discard", b"1") + request(b"hash-start", b"5") + request(b"hash", b"5")
    worker = subprocess.run([binary, "--composer-extract-zip"], input=requests,
                            capture_output=True, check=True, timeout=30)
    assert worker.stdout == b"1111011" + sha256(good_zip).hexdigest().encode(), worker.stdout
    print("ZIP worker: discarded job released its queue slot")

    if sys.platform == "darwin":
        failing_tools = root / "failing-tools"
        failing_tools.mkdir()
        unzip = failing_tools / "unzip"
        unzip.write_text("#!/bin/sh\necho 'fixture unzip failure' >&2\nexit 2\n")
        unzip.chmod(0o755)
        standard_path = env.get("PATH", os.defpath)
        env["PATH"] = str(failing_tools) + os.pathsep + standard_path
        with zipfile.ZipFile(archive, "w", compression=zipfile.ZIP_DEFLATED) as fixture:
            fixture.writestr("asset", payload)
        small_zip = archive.read_bytes()
        for data in (good_zip, small_zip):
            expected = [install(official, data, fresh_cache=attempt == 0) for attempt in range(2)]
            for attempt, baseline in enumerate(expected):
                assert baseline.returncode == 0 and b"falling back to ZipArchive" in baseline.stdout, baseline.stdout
                actual = install(integrated, data, fresh_cache=attempt == 0)
                assert actual.returncode == 0, actual.stdout
                assert diagnostics(actual) == diagnostics(baseline), (attempt, actual.stdout, baseline.stdout)
                assert (project / "vendor" / "fixture" / "asset" / "asset").read_bytes() == payload
                assert not (cache / "files.php-rs-extracted-v2").exists()
        env["PATH"] = standard_path
        print("ZIP worker: warm reinstall preserved external extractor failure diagnostics")

        restricted_archives = root / "restricted-cache" / "files"
        restricted_archives.mkdir(parents=True)
        restricted_php = project / "restricted-php"
        restricted_php.write_text(
            '#!/bin/sh\nexec "$TEST_SYSTEM_PHP" -d "open_basedir=$TEST_BASEDIR" '
            '-d "sys_temp_dir=$TEST_TEMP" "$@"\n'
        )
        restricted_php.chmod(0o755)
        allowed = [project, archive, restricted_archives, Path(official[1]).parent, Path("/usr/bin")]
        env.update(TEST_SYSTEM_PHP=shutil.which(official[0]), TEST_TEMP=str(project),
                   TEST_BASEDIR=os.pathsep.join(str(path.resolve()) for path in allowed),
                   COMPOSER_HOME=str(project / "home"), COMPOSER_CACHE_DIR=str(project / "cache"),
                   COMPOSER_CACHE_FILES_DIR=str(restricted_archives),
                   XDG_CACHE_HOME=str(project / "runtime"), PHP_RS_COMPOSER_PHP=str(restricted_php),
                   PATH="/usr/bin:/bin")
        expected = install([restricted_php, official[1]], good_zip, fresh_cache=False)
        shutil.rmtree(restricted_archives)
        restricted_archives.mkdir()
        actual = install(integrated, good_zip, fresh_cache=False)
        assert actual.returncode == expected.returncode == 0, (expected.stdout, actual.stdout)
        assert actual.stdout == expected.stdout, (expected.stdout, actual.stdout)
        assert (project / "vendor" / "fixture" / "asset" / "asset").read_bytes() == payload
        assert not restricted_archives.with_name("files.php-rs-extracted-v2").exists()
        print("ZIP worker: restricted installation matched Composer and left the cache sibling untouched")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("phar", type=Path)
    parser.add_argument("--php", default=shutil.which("php"))
    parser.add_argument("--php-rs", type=Path, default=Path("target/release/php-rs"))
    args = parser.parse_args()
    phar = str(args.phar.resolve(strict=True))
    binary = str(args.php_rs.resolve(strict=True))
    flags = ["--no-interaction", "--no-progress"]
    env = {key: value for key, value in os.environ.items()
           if not key.startswith(("COMPOSER", "PHP_RS_COMPOSER"))}
    env.update(COMPOSER_ROOT_VERSION="1.0.0", COMPOSER_DISABLE_NETWORK="1",
               PHP_RS_COMPOSER_PHAR=phar, COMPOSER_ALLOW_SUPERUSER="1")

    with tempfile.TemporaryDirectory(prefix="composer-plugin-parity-") as tmp:
        root = Path(tmp)
        archive = root / "plugin.zip"
        with zipfile.ZipFile(archive, "w") as fixture:
            fixture.writestr("plugin/src/Plugin.php", PLUGIN)
        package = {
            "name": "fixture/plugin", "version": "1.0.0", "type": "composer-plugin",
            "dist": {"type": "zip", "url": archive.as_uri()},
            "require": {"composer-plugin-api": "^2.0", "fixture/contract": "^1.0"},
            "extra": {"class": "Fixture\\Plugin"},
            "autoload": {"psr-4": {"Fixture\\": "src/"}},
        }
        providers = [
            {
                "name": "fixture/provider", "version": version, "type": "metapackage",
                "provide": {"fixture/contract": version},
            }
            for version in ("1.0.0", "1.1.0", "2.0.0")
        ]
        dev_archive = root / "dev-tool.zip"
        with zipfile.ZipFile(dev_archive, "w") as fixture:
            fixture.writestr("dev-tool/tool.php", "<?php echo 'dev tool';")
        dev_tool = {
            "name": "fixture/dev-tool", "version": "1.0.0",
            "dist": {"type": "zip", "url": dev_archive.as_uri()}, "bin": ["tool.php"],
        }
        manifest = {
            "name": "fixture/project",
            "require": {"fixture/plugin": "1.0.0", "fixture/provider": "*"},
            "require-dev": {"fixture/dev-tool": "1.0.0"},
            "repositories": [
                {"packagist.org": False},
                {"type": "package", "package": [package, dev_tool, *providers]},
            ],
            "config": {"allow-plugins": {"fixture/plugin": True}},
            "scripts": {
                "post-install-cmd": ["@php record.php direct", "@composer run-script record"],
                "record": "@php record.php nested",
            },
        }
        project = root / "project"
        project.mkdir()
        env.update(COMPOSER_HOME=str(root / "home"), COMPOSER_CACHE_DIR=str(root / "cache"),
                   XDG_CACHE_HOME=str(root / "runtime"))
        (project / "composer.json").write_text(json.dumps(manifest))
        (project / "record.php").write_text(
            '<?php require __DIR__ . "/vendor/autoload.php";'
            'if (!class_exists("Composer\\InstalledVersions")) exit(1);'
            'if ($argv[1] === "nested") file_put_contents("events.log", "script\\n", FILE_APPEND);'
            'file_put_contents("entry-" . $argv[1] . ".log", getenv("COMPOSER_BINARY"));'
        )
        official = [args.php, phar]
        expected = None
        commands = [
            ("official", official, args.php),
            ("system", [binary, "composer"], args.php),
            ("vm", [binary, "composer"], binary),
        ]
        lock_path = project / "composer.lock"
        manifest_path = project / "composer.json"
        manifest_bytes = manifest_path.read_bytes()
        lock = None
        for label, command, runtime in commands:
            env["PHP_RS_COMPOSER_PHP"] = runtime
            subprocess.run([*command, "update", "--no-install", "--no-scripts", "--no-audit", *flags],
                           cwd=project, env=env, check=True)
            actual_lock = lock_path.read_bytes()
            if lock is None:
                lock = actual_lock
                packages = {p["name"]: p["version"] for p in json.loads(lock)["packages"]}
                assert packages == {"fixture/plugin": "1.0.0", "fixture/provider": "1.1.0"}, packages
            assert actual_lock == lock, label
            assert manifest_path.read_bytes() == manifest_bytes, label
            lock_path.unlink()
            print(f"{label}: resolver produced matching lock bytes")

        lock_path.write_bytes(lock)
        # Exercise automatic fallback separately from an explicit VM override.
        no_php_path = root / "no-php-path"
        no_php_path.mkdir()
        for tool in ("git", "unzip", "7z", "7zz"):
            if executable := shutil.which(tool):
                (no_php_path / tool).symlink_to(executable)
        # The runtime cache can be reached through a symlink. Scripts still
        # receive the canonical PHAR filename, as in the official entry point.
        runtime_cache = root / "runtime-physical"
        cached_phar = runtime_cache / "php-rs" / "composer" / "composer-2.11.2.phar"
        cached_phar.parent.mkdir(parents=True, mode=0o700)
        shutil.copyfile(phar, cached_phar)
        cache_alias = root / "runtime-alias"
        cache_alias.symlink_to(runtime_cache, target_is_directory=True)
        for label, command, runtime in [
            *commands, ("fallback", [binary, "composer"], None),
            ("cached", [binary, "composer"], args.php),
        ]:
            install_env = env.copy()
            expected_entry = phar
            if label == "cached":
                install_env.pop("PHP_RS_COMPOSER_PHAR")
                install_env["XDG_CACHE_HOME"] = str(cache_alias)
                expected_entry = str(cached_phar.resolve())
            if runtime is None:
                install_env.pop("PHP_RS_COMPOSER_PHP", None)
                install_env["PATH"] = str(no_php_path)
            else:
                install_env["PHP_RS_COMPOSER_PHP"] = runtime
            result = subprocess.run([*command, "install", *flags], cwd=project, env=install_env,
                                    stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
            if result.returncode:
                raise SystemExit(f"{label}: {result.stdout.decode(errors='replace')}")
            assert (project / "events.log").read_bytes() == b"activate\nactivate\nscript\n", label
            assert (project / "composer.lock").read_bytes() == lock, label
            actual = snapshot(project / "vendor")
            if expected is None:
                expected = actual
            assert actual == expected, label
            for execution in ("direct", "nested"):
                entry = project / f"entry-{execution}.log"
                assert entry.read_text() == expected_entry, (label, execution, entry.read_text())
                entry.unlink()
            print(f"{label}: plugin activation, script order and {len(actual)} vendor entries matched")
            (project / "events.log").unlink()
            shutil.rmtree(project / "vendor")

        manifest["config"]["allow-plugins"]["fixture/plugin"] = False
        (project / "composer.json").write_text(json.dumps(manifest))
        for label, command, runtime in commands:
            env["PHP_RS_COMPOSER_PHP"] = runtime
            subprocess.run([*command, "install", *flags], cwd=project, env=env,
                           stdout=subprocess.PIPE, stderr=subprocess.STDOUT, check=True)
            assert (project / "events.log").read_bytes() == b"script\n", label
            assert (project / "composer.lock").read_bytes() == lock, label
            (project / "events.log").unlink()
            shutil.rmtree(project / "vendor")
            print(f"{label}: explicit plugin denial respected")


        # Establish the official production snapshot, then exercise both
        # directions of runtime handoff on the same vendor directory.
        def install(command, runtime, *options):
            env["PHP_RS_COMPOSER_PHP"] = runtime
            subprocess.run([*command, "install", "--no-scripts", *flags, *options],
                           cwd=project, env=env, capture_output=True, check=True)
            assert lock_path.read_bytes() == lock
            return snapshot(project / "vendor")

        production = install(official, args.php, "--no-dev")
        assert "fixture/dev-tool/tool.php" not in production
        assert "bin/tool.php" not in production
        for label, command, runtime in commands[1:]:
            assert install(command, runtime) == expected, label
            assert install(official, args.php, "--no-dev") == production, label
            assert install(official, args.php) == expected, label
            assert install(command, runtime, "--no-dev") == production, label
            print(f"{label}: bidirectional vendor handoff and dev binary removal matched")
        shutil.rmtree(project / "vendor")

        # Each downloader seeds an isolated cache. Hide the source archives
        # before the other runtime installs, proving it can use that cache.
        for index, (label, command, runtime) in enumerate(commands):
            cache = root / f"download-only-{label}"
            env["COMPOSER_CACHE_DIR"] = str(cache)
            env["PHP_RS_COMPOSER_PHP"] = runtime
            subprocess.run([*command, "install", "--download-only", "--no-scripts", *flags],
                           cwd=project, env=env, capture_output=True, check=True)
            vendor = project / "vendor"
            assert not snapshot(vendor), label
            assert lock_path.read_bytes() == lock, label
            assert not (project / "events.log").exists(), label
            cached_archives = list((cache / "files").rglob("*.zip"))
            assert len(cached_archives) == 2, (label, cached_archives)
            parked_archives = [path.with_suffix(".parked") for path in (archive, dev_archive)]
            for original, parked in zip((archive, dev_archive), parked_archives, strict=True):
                original.rename(parked)
            try:
                next_label, next_command, next_runtime = commands[(index + 1) % len(commands)]
                assert install(next_command, next_runtime) == expected, (label, next_label)
            finally:
                for original, parked in zip((archive, dev_archive), parked_archives, strict=True):
                    parked.rename(original)
            shutil.rmtree(vendor)
            print(f"{label}: --download-only cache consumed by {next_label}")
        env["COMPOSER_CACHE_DIR"] = str(root / "cache")

        manifest["require"]["fixture/provider"] = "2.0.0"
        manifest_path.write_text(json.dumps(manifest))
        failure = None
        for label, command, runtime in commands:
            env["PHP_RS_COMPOSER_PHP"] = runtime
            result = subprocess.run(
                [*command, "update", "fixture/provider", "--no-install", "--no-scripts", "--no-audit", *flags],
                cwd=project, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            )
            assert result.returncode == 2, (label, result.stdout)
            if failure is None:
                failure = result.stdout
            assert result.stdout == failure, (label, result.stdout)
            assert lock_path.read_bytes() == lock, label
            print(f"{label}: conflicting partial update preserved the lock and matched diagnostics")

        check_source_install(root, project, commands, env, flags)
        check_corrupt_zip(root, official, binary, env, flags)


if __name__ == "__main__":
    main()
