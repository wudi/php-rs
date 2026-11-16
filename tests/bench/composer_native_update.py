#!/usr/bin/env python3
"""Compare native local-package lock resolution with Composer 2.11.2."""

import argparse
from datetime import datetime, timedelta, timezone
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import tarfile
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
    verify_init(root, official, native, env, flags)
    verify_project_file_override(root, official, native, env, flags)
    verify_reinstall(root, official, native, env, flags, run)
    verify_installed_versions_refresh(root, official, native, env, flags)
    verify_repeat_install_output(root, official, native, env, flags)
    verify_autoload_bootstrap(root, official, native, env, flags)
    verify_partial_update(root, official, native, run, flags)
    verify_temporary_constraints(root, official, native, run, flags)
    verify_update_scope(root, official, native, run, flags)
    verify_path_repository(root, official, native, run, flags)
    verify_target_directories(root, official, native, env, flags)
    verify_require(root, official, native, run, flags)
    verify_remove(root, official, native, run, flags)
    verify_refresh(root, official, native, run, flags)
    verify_binary_proxies(root, official, native, run, flags)
    verify_create_project(root, official, native, run, flags)
    verify_check_platform(root, official, native, run, flags)
    verify_library_requirements(root, official, native, run, flags)
    verify_run_script(root, official, native, env)
    verify_named_scripts(root, official, native, env, flags)
    verify_php_callbacks(root, official, native, env, flags)
    verify_php_callback_services(root, official, native, env, flags)
    verify_plugin_permissions(root, official, native, env, flags)
    verify_plugin_lifecycle(root, official, native, env, flags)
    verify_plugin_subscribers(root, official, native, env, flags)
    verify_plugin_package_events(root, official, native, env, flags)
    verify_exec(root, official, native, env)
    verify_validate(root, official, native, env)
    verify_diagnose(root, official, native, env, flags)
    verify_show(root, official, native, env)
    verify_show_platform(root, official, native, env)
    verify_depends(root, official, native, env, flags, run)
    verify_prohibits(root, official, native, env, flags, run)
    verify_fund(root, official, native, env, flags)
    verify_licenses(root, official, native, env, flags, run)
    verify_suggests(root, official, native, env, flags, run)
    verify_global(root, official, native, env, flags)
    verify_config(root, official, native, env, flags)
    verify_config_actions(root, official, native, env, flags)
    verify_global_repositories(root, official, native, env, flags)
    verify_outdated(root, official, native, env, flags, run)
    verify_archive(root, official, native, env, flags)
    verify_root_git_version(root, official, native, env, flags)
    verify_non_git_root_versions(root, official, native, env, flags)
    verify_bump(root, official, native, env, flags)
    verify_bump_after_update(root, official, native, env, flags)
    print("Local package resolution, platform backtracking, virtual links, dev locks, policy and official install matched")


def verify_diagnose(root, official, native, env, flags):
    project = root / "diagnose-project"
    project.mkdir()
    home = root / "diagnose-home"
    home.mkdir()
    # These files enable the PHAR's fingerprint reporting in offline diagnosis.
    for key in ("keys.tags.pub", "keys.dev.pub"):
        (home / key).touch()
    diagnose_env = dict(env, COMPOSER_HOME=str(home), COMPOSER_ROOT_VERSION="1.0.0")
    manifest = {
        "name": "fixture/diagnose",
        "description": "Diagnose fixture",
        "license": "MIT",
        "config": {"platform": {"php": "8.3.0"}},
        "repositories": [
            {"type": "composer", "url": "https://repository.example.invalid"},
            {"type": "composer", "url": root.as_uri()},
        ],
    }
    lock = {"content-hash": "example", "packages": [], "packages-dev": []}

    def check(expected, project_lines):
        network_skip = "SKIP Network is disabled by COMPOSER_DISABLE_NETWORK."
        shared_lines = [
            *project_lines,
            "Checking platform settings: OK",
            "Checking http connectivity to packagist: " + network_skip,
            "Checking https connectivity to packagist: " + network_skip,
            "Checking github.com rate limit: " + network_skip,
            "Checking disk free space: OK",
        ]
        if project_lines:
            shared_lines.insert(-2, "Checking connectivity to https://repository.example.invalid: " + network_skip)
        for command in (official, native):
            result = subprocess.run(
                [*command, "diagnose", *flags], env=diagnose_env, cwd=project,
                capture_output=True, text=True,
            )
            assert (result.returncode, result.stderr) == (expected, ""), (result.stdout, result.stderr)
            lines = result.stdout.splitlines()
            assert [line for line in lines if line in shared_lines] == shared_lines, lines
            assert any(line.startswith("Checking git settings: OK git version ") for line in lines), lines
            assert not any(root.as_uri() in line for line in lines), lines
            if not project_lines:
                assert not any(line.startswith("Checking composer.json:") for line in lines), lines
            else:
                assert any(line.startswith("PHP version: 8.3.0 - Package overridden via config.platform, actual: ")
                           for line in lines), lines

    check(0, [])
    (project / "composer.json").write_text(json.dumps(manifest))
    (project / "composer.lock").write_text(json.dumps(lock))
    check(0, ["Checking composer.json: OK", "Checking composer.lock: OK"])

    (project / "composer.json").write_text(json.dumps(dict(manifest, require={"fixture/example": "*"})))
    warning = [
        "Checking composer.json: WARNING",
        "require.fixture/example : unbound version constraints (*) should be avoided",
    ]
    check(1, [*warning, "Checking composer.lock: OK"])

    lock["packages"].append({"description": 42})
    (project / "composer.lock").write_text(json.dumps(lock))
    check(2, [*warning, "Checking composer.lock: FAIL",
              "packages[0].description : Integer value found, but a string is required"])

    (project / "composer.json").rename(project / "workbench.json")
    (project / "composer.lock").rename(project / "workbench.lock")
    diagnose_env["COMPOSER"] = "workbench.json"
    check(2, [*warning, "Checking composer.lock: FAIL",
              "packages[0].description : Integer value found, but a string is required"])


def verify_init(root, official, native, env, flags):
    package = {"name": "fixture/dependency", "version": "1.2.3", "type": "metapackage"}
    package_repo = json.dumps({"type": "package", "package": package}, separators=(",", ":"))
    local_index = root / "init-packages.json"
    local_index.write_text(json.dumps({"packages": {"fixture/dependency": {"1.2.3": package}}}))
    results = []
    for label, command in (("official", official), ("native", native)):
        parent = root / f"init-{label}"
        project = parent / "HTTPClient"
        project.mkdir(parents=True)
        environment = env | {
            "COMPOSER_ROOT_VERSION": "1.0.0",
            "COMPOSER_DEFAULT_VENDOR": "AcmeSDK",
            "COMPOSER_DEFAULT_AUTHOR": "Jean Bélanger",
            "COMPOSER_DEFAULT_EMAIL": "jean@example.org",
            "GIT_CONFIG_NOSYSTEM": "1",
        }
        ui_flags = [flag for flag in flags if flag != "--no-interaction"]

        def execute(*args, answers=None, error=None, cwd=project, overrides=None):
            result = subprocess.run([*command, *args, *flags] if answers is None
                                    else [*command, *args, *ui_flags],
                                    cwd=cwd, env=environment | (overrides or {}) | (
                                        {"COMPOSER_TESTS_ARE_RUNNING": "1"} if answers is not None else {}),
                                    input=answers, capture_output=True, text=True, timeout=20)
            assert result.returncode == (1 if error else 0), (args, result)
            if error:
                assert error in " ".join(result.stderr.split()), result.stderr
            return result

        generated = execute("init", "--description=Métadonnées", "--homepage=https://example.org",
                            "--require=fixture/dependency:^1", "--require=php", "--require=>=8.0",
                            "--require-dev=ext-json:*", "--type=project",
                            "--stability=beta", "--license=MIT", "--autoload=src/",
                            '--repository={"packagist.org":false}', "--repository", package_repo)
        manifest = project / "composer.json"
        contents = manifest.read_bytes()
        data = json.loads(contents)
        assert data["name"] == "acme-sdk/http-client"
        assert data["require"] == {"fixture/dependency": "^1", "php": ">=8.0"}
        assert data["autoload"] == {"psr-4": {"AcmeSdk\\HttpClient\\": "src/"}}
        assert data["authors"] == [{"name": "Jean Bélanger", "email": "jean@example.org"}]
        assert (project / "src").is_dir() and not (project / "vendor").exists()
        execute("update", "--no-install", "--no-audit")
        lock = json.loads((project / "composer.lock").read_bytes())
        assert [item["name"] for item in lock["packages"]] == ["fixture/dependency"]
        execute("init", "--name=Bad/Name", error="The package name Bad/Name is invalid")
        execute("init", "--name=fixture/valid", "--require=fixture/dep",
                error="is missing a version constraint")
        execute("init", "--name=fixture/valid", "--author=Person <bad>",
                error='Invalid email "bad"')
        assert manifest.read_bytes() == contents

        standalone = parent / "standalone"
        standalone.mkdir()
        execute("init", "--name=fixture/standalone", "--autoload=lib/", "--no-cache",
                "--repository", str(local_index), cwd=standalone,
                overrides={"COMPOSER": "project.json"})
        alternate = (standalone / "project.json").read_bytes()
        assert json.loads(alternate)["repositories"] == [
            {"type": "composer", "url": local_index.as_uri()}
        ]
        assert (standalone / "lib").is_dir()
        assert (standalone / "vendor/autoload.php").is_file()

        interactive = parent / "interactive"
        interactive.mkdir()
        subprocess.run(["git", "init", "-q"], cwd=interactive, env=environment, check=True)
        (interactive / ".gitignore").write_text("/existing")
        (interactive / ".gitattributes").write_text("/fixture.php export-ignore")
        answers = "\n".join(["fixture/interactive", "Description", "n", "stable", "library",
                             "MIT", "y", "fixture/dependency", "", "", "n", "n", "y", "y", "y", "n", ""])
        response = execute("init", '--repository={"packagist.org":false}', "--repository", package_repo,
                           answers=answers, cwd=interactive)
        interactive_json = (interactive / "composer.json").read_bytes()
        assert json.loads(interactive_json)["require"] == {"fixture/dependency": "^1.2"}
        assert (interactive / ".gitignore").read_text() == "/existing\n/vendor/\n"
        assert (interactive / ".gitattributes").read_text() == "/fixture.php export-ignore\ncomposer.lock export-ignore\n"
        cancel = "\n".join(["fixture/cancelled", "", "n", "", "", "", "n", "n", "n", "n", ""])
        execute("init", answers=cancel, cwd=interactive, error="Command aborted")
        assert (interactive / "composer.json").read_bytes() == interactive_json

        auto_install = parent / "interactive-install"
        auto_install.mkdir()
        install_answers = "\n".join(["fixture/installed", "", "n", "", "project", "",
                                     "n", "n", "y", "y", ""])
        execute("init", "--require=fixture/dependency:1.2.3",
                '--repository={"packagist.org":false}', "--repository", package_repo,
                answers=install_answers, cwd=auto_install, overrides={"COMPOSER": "project.json"})
        installed = json.loads((auto_install / "vendor/composer/installed.json").read_bytes())
        assert [package["name"] for package in installed["packages"]] == ["fixture/dependency"]
        assert (auto_install / "project.lock").is_file()
        assert not (auto_install / "composer.lock").exists()
        results.append((contents, generated.stdout, generated.stderr, lock, alternate,
                        interactive_json, response.stdout, response.stderr))
    assert results[0] == results[1], [index for index in range(len(results[0]))
                                     if results[0][index] != results[1][index]]
    print("Project init bytes, repositories, dependency discovery, autoload, cancellation and Git prompts matched")


def verify_project_file_override(root, official, native, env, flags):
    archive = root / "alternate-file.zip"
    with zipfile.ZipFile(archive, "w") as stream:
        stream.writestr("package/payload.txt", "locked payload\n")
    template = root / "alternate-template.zip"
    with zipfile.ZipFile(template, "w") as stream:
        stream.writestr("template/composer.json", json.dumps({
            "name": "fixture/template", "version": "1.0.0", "type": "project",
            "repositories": [{"packagist.org": False}],
            "scripts": {"post-root-package-install": "@php probe.php",
                        "post-update-cmd": "@php probe.php", "post-create-project-cmd": "@php probe.php"},
        }))
        stream.writestr("template/probe.php", "<?php file_put_contents('manifest-env', "
                        "(getenv('COMPOSER') === false ? 'standard' : getenv('COMPOSER')).PHP_EOL, FILE_APPEND);")
    template_repo = json.dumps({"type": "package", "package": {
        "name": "fixture/template", "version": "1.0.0", "type": "project",
        "dist": {"type": "zip", "url": template.as_uri()},
    }})
    packages = [
        {"name": "fixture/runtime", "version": "1.1.0", "type": "library",
         "license": ["MIT"], "dist": {"type": "zip", "url": archive.as_uri()}},
        {"name": "fixture/tools", "version": "1.2.0", "type": "metapackage"},
        {"name": "fixture/new", "version": "2.3.0", "type": "metapackage"},
    ]
    baseline = {
        "name": "fixture/selected-file", "version": "1.0.0", "type": "project",
        "description": "Selected project files", "license": "MIT",
        "require": {"fixture/runtime": "1.1.0"}, "require-dev": {"fixture/tools": "^1.0"},
        "config": {"vendor-dir": "deps"},
        "repositories": [{"packagist.org": False}, {"type": "package", "package": packages}],
        "scripts": {"mark": "@php mark.php"},
        "target-dir": "Legacy/Dir",
        "autoload": {"psr-0": {"Legacy\\Dir\\": ""}},
    }
    results = []
    for label, command in (("official", official), ("native", native)):
        project = root / f"alternate-project-{label}"
        project.mkdir()
        (project / "profiles").mkdir()
        selected = project / "profiles/project.json"
        selected.write_text(json.dumps(baseline))
        decoy = {
            project / "composer.json": b'{"name":"fixture/decoy","version":"1.0.0","type":"project"}\n',
            project / "composer.lock": b'{"packages":[],"packages-dev":[]}\n',
        }
        for file, contents in decoy.items():
            file.write_bytes(contents)
        (project / "mark.php").write_text("<?php file_put_contents('ran-marker', 'selected manifest');")
        (project / "Target.php").write_text("<?php namespace Legacy\\Dir; class Target {}")

        def execute(*args, filename=" profiles/project.json ", expected=0, scripts=False):
            used_flags = [flag for flag in flags
                          if flag != "--no-scripts" or not (scripts or args[0] in ("show", "run-script"))]
            result = subprocess.run([*command, *args, *used_flags], cwd=project,
                                    env=env | {"COMPOSER": str(filename)},
                                    capture_output=True, text=True, timeout=30)
            assert result.returncode == expected, (args, result.stdout, result.stderr)
            for file, contents in decoy.items():
                assert file.read_bytes() == contents, (args, file)
            return result

        lock = selected.with_suffix(".lock")
        execute("update", "--no-install", "--no-audit")
        assert lock.is_file() and not (project / "profiles/deps").exists()
        indexed = json.loads(lock.read_bytes())
        assert [item["name"] for item in indexed["packages"]] == ["fixture/runtime"]
        assert [item["name"] for item in indexed["packages-dev"]] == ["fixture/tools"]
        original_bytes = (selected.read_bytes(), lock.read_bytes())
        execute("install", filename=selected)
        assert (selected.read_bytes(), lock.read_bytes()) == original_bytes
        vendor = project / "deps"
        payload = vendor / "fixture/runtime/payload.txt"
        assert payload.read_text() == "locked payload\n"
        assert (vendor / "autoload.php").is_file()
        assert not (project / "vendor").exists()
        for php in (official[0], native[0]):
            subprocess.run([php, "-r", r"require 'deps/autoload.php'; exit(class_exists('Legacy\\Dir\\Target') ? 0 : 1);"],
                           cwd=project, check=True, capture_output=True, timeout=20)
        payload.write_text("damaged")
        execute("reinstall", "fixture/runtime")
        assert payload.read_text() == "locked payload\n"
        assert (selected.read_bytes(), lock.read_bytes()) == original_bytes
        report = json.loads(execute("show", "--locked", "--format=json").stdout)
        assert [item["name"] for item in report["locked"]] == ["fixture/runtime", "fixture/tools"]
        audited = json.loads(execute("audit", "--locked", "--format=json").stdout)
        assert audited["advisories"] == []
        execute("validate", "--check-lock")
        execute("run-script", "mark")
        assert (project / "ran-marker").read_text() == "selected manifest"

        execute("require", "fixture/new", "--no-audit")
        assert json.loads(selected.read_bytes())["require"]["fixture/new"] == "^2.3"
        assert "fixture/new" in {item["name"] for item in json.loads(lock.read_bytes())["packages"]}
        execute("remove", "fixture/new", "--no-audit")
        assert "fixture/new" not in json.loads(selected.read_bytes())["require"]
        before_failure = (selected.read_bytes(), lock.read_bytes())
        execute("require", "fixture/runtime:99.0.0", "--no-audit", expected=2)
        assert (selected.read_bytes(), lock.read_bytes()) == before_failure

        execute("bump", "--dev-only")
        bumped = json.loads(selected.read_bytes())
        assert bumped["require-dev"]["fixture/tools"] == "^1.2"
        bumped["extra"] = {"updated": True}
        selected.write_text(json.dumps(bumped))
        old_hash = json.loads(lock.read_bytes())["content-hash"]
        execute("update", "--lock", "--no-install", "--no-audit")
        refreshed = json.loads(lock.read_bytes())
        assert refreshed["content-hash"] != old_hash
        assert refreshed["packages"] == indexed["packages"]
        assert refreshed["packages-dev"] == indexed["packages-dev"]
        bumped["repositories"][1]["package"][1]["version"] = "1.3.0"
        selected.write_text(json.dumps(bumped))
        execute("update", "--no-install", "--no-audit", "--bump-after-update=dev")
        assert json.loads(selected.read_bytes())["require-dev"]["fixture/tools"] == "^1.3"
        assert json.loads(lock.read_bytes())["packages-dev"][0]["version"] == "1.3.0"

        extensionless = project / "profiles/standalone"
        extensionless.write_text(json.dumps({
            "name": "fixture/standalone", "type": "project",
            "repositories": [{"packagist.org": False}],
            "config": {"vendor-dir": "standalone-deps"},
        }))
        execute("install", filename=extensionless)
        assert extensionless.with_name("standalone.lock").is_file()
        assert (project / "standalone-deps/autoload.php").is_file()
        execute("create-project", "--no-audit", filename=extensionless)
        execute("create-project", "fixture/template", "created", "1.0.0",
                "--repository", template_repo, "--no-audit", filename=extensionless, scripts=True)
        assert (project / "created/composer.lock").is_file()
        assert (project / "created/vendor/autoload.php").is_file()
        assert (project / "created/manifest-env").read_text().splitlines() == ["standard"] * 3
        results.append((indexed, json.loads(selected.read_bytes()), refreshed, report, audited))
    assert results[0] == results[1], [index for index, (left, right) in
                                     enumerate(zip(*results)) if left != right]
    print("COMPOSER path selection, lockless and locked install, readers, mutations and rollback matched")


def verify_reinstall(root, official, native, env, flags, run):
    projects = []
    for implementation, command in (("official", official), ("native", native)):
        project = root / f"reinstall-{implementation}"
        project.mkdir()
        archives = {}
        packages = []
        for name in ("app", "other"):
            archive = project / f"{name}.zip"
            with zipfile.ZipFile(archive, "w") as stream:
                stream.writestr("package/payload.txt", f"original {name}\n")
                stream.writestr(f"package/{name}.php", "<?php echo 'binary';")
            archives[name] = archive
            packages.append({
                "name": f"fixture/{name}", "version": "1.0.0", "type": "library",
                "dist": {"type": "zip", "url": archive.as_uri()}, "bin": [f"{name}.php"],
            })
        manifest = {
            "name": "fixture/reinstall", "version": "1.0.0", "type": "project",
            "require": {"fixture/app": "*", "fixture/other": "*"},
            "require-dev": {"fixture/meta": "*"},
            "config": {"vendor-dir": "deps"},
            "scripts": {
                "pre-install-cmd": "@php script.php pre",
                "post-install-cmd": "@php script.php post",
            },
            "repositories": [{"packagist.org": False}, {"type": "package", "package": [
                *packages, {"name": "fixture/meta", "version": "1.0.0", "type": "metapackage"}
            ]}],
        }
        config = project / "composer.json"
        config.write_text(json.dumps(manifest))
        (project / "script.php").write_text(
            "<?php file_put_contents('events', $argv[1].':'.getenv('COMPOSER_DEV_MODE').PHP_EOL, FILE_APPEND);"
        )
        run([*official, "update", "--no-install", "--no-audit", *flags], project)
        run([*command, "install", *flags], project)
        vendor = project / "deps"
        lock_path = project / "composer.lock"
        lock = json.loads(lock_path.read_bytes())
        lock["packages"][0]["version"] = "99.0.0"
        lock_path.write_text(json.dumps(lock))
        inputs = (config.read_bytes(), lock_path.read_bytes())

        def reinstall(*args, scripts=False):
            selected = [flag for flag in flags if not (scripts and flag == "--no-scripts")]
            return subprocess.run([*command, "reinstall", *args, *selected], cwd=project,
                                  env=env, capture_output=True, text=True)

        missing = reinstall("fixture/not-installed*")
        assert missing.returncode == 1
        assert missing.stderr.splitlines() == [
            'Pattern "fixture/not-installed*" does not match any currently installed packages.',
            'Found no packages to reinstall, aborting.',
        ]
        assert not (project / "events").exists()
        app = vendor / "fixture" / "app" / "payload.txt"
        other = vendor / "fixture" / "other" / "payload.txt"
        proxy = vendor / "bin" / "app.php"
        app.write_text("damaged")
        other.write_text("edited elsewhere")
        proxy.unlink()
        static_map = vendor / "composer/autoload_static.php"
        previous_map = static_map.read_bytes()
        static_map.unlink()
        inventory_file = vendor / "composer/installed.json"
        previous_inventory = inventory_file.read_bytes()
        result = reinstall("fixture/a*", scripts=True)
        assert result.returncode == 0, result.stderr
        assert app.read_text() == "original app\n"
        assert other.read_text() == "edited elsewhere"
        assert proxy.is_file()
        assert static_map.read_bytes() == previous_map
        assert inventory_file.read_bytes() == previous_inventory
        assert (project / "events").read_text().splitlines() == ["pre:1", "post:1"]
        inventory = json.loads((vendor / "composer/installed.json").read_bytes())
        assert inventory["packages"][0]["version"] == "1.0.0"

        result = reinstall("--type", "library", "--no-autoloader")
        assert result.returncode == 0, result.stderr
        assert other.read_text() == "original other\n"
        result = reinstall("--type=metapackage")
        assert result.returncode == 0, result.stderr
        assert (config.read_bytes(), lock_path.read_bytes()) == inputs

        # Package archives use different file URLs for each project.
        snapshot = vendor_snapshot(vendor, True)
        for package in snapshot["composer/installed.json"][0]["packages"]:
            if "dist" in package:
                package["dist"]["url"] = Path(package["dist"]["url"]).name
        projects.append(snapshot)

        shutil.rmtree(other.parent)
        lock_path.unlink()
        result = reinstall("fixture/app", "--no-autoloader")
        assert result.returncode == 0, result.stderr
        assert not lock_path.exists() and not other.exists()
        assert app.read_text() == "original app\n"
        lock_path.write_bytes(inputs[1])

        if implementation == "native":
            app.write_text("before failed reinstall")
            # Fail publication after the selected package has already moved.
            installed_php = vendor / "composer" / "installed.php"
            versions = installed_php.read_bytes()
            installed_php.unlink()
            installed_php.mkdir()
            proxy.unlink()
            exchanged = (app.parent, vendor / "composer/installed.json")
            inodes = [path.stat().st_ino for path in exchanged]
            before = vendor_snapshot(vendor, True)
            result = reinstall("fixture/app")
            assert result.returncode != 0 and "refusing to overwrite directory" in result.stderr
            assert vendor_snapshot(vendor, True) == before
            assert [path.stat().st_ino for path in exchanged] == inodes
            assert not proxy.exists()
            assert not list(project.glob(".composer-reinstall-*"))
            installed_php.rmdir()
            installed_php.write_bytes(versions)

            archives["app"].unlink()
            before = vendor_snapshot(vendor, True)
            result = reinstall("fixture/app", "--no-cache")
            assert result.returncode != 0
            assert vendor_snapshot(vendor, True) == before
            assert (config.read_bytes(), lock_path.read_bytes()) == inputs

    assert projects[0] == projects[1], sorted(
        key for key in projects[0].keys() | projects[1].keys()
        if projects[0].get(key) != projects[1].get(key)
    )
    path_project = root / "reinstall-path"
    source = path_project / "local"
    source.mkdir(parents=True)
    (source / "composer.json").write_text(json.dumps({
        "name": "fixture/path", "version": "1.0.0",
        "autoload": {"classmap": ["Example.php"]},
    }))
    (source / "Example.php").write_text("<?php class Example {}")
    (path_project / "composer.json").write_text(json.dumps({
        "name": "fixture/reinstall-path", "version": "1.0.0",
        "require": {"fixture/path": "1.0.0"},
        "repositories": [{"packagist.org": False}, {"type": "path", "url": "local"}],
    }))
    run([*native, "update", "--no-audit", *flags], path_project)
    link = path_project / "vendor/fixture/path"
    target = os.readlink(link)
    link.unlink()
    run([*native, "reinstall", "fixture/path", *flags], path_project)
    assert os.readlink(link) == target and link.resolve() == source.resolve()
    run([*native, "reinstall", "fixture/path", *flags], path_project)
    assert os.readlink(link) == target and link.resolve() == source.resolve()
    assert b"'Example'" in (path_project / "vendor/composer/autoload_classmap.php").read_bytes()
    print("Selected reinstall, type filters, hooks, binaries and failure rollback matched")


def verify_repeat_install_output(root, official, native, env, flags):
    reports = []
    inventories = []
    for label, command in (("official", official), ("native", native)):
        project = root / f"repeat-install-output-{label}"
        project.mkdir()
        (project / "composer.json").write_text(json.dumps({
            "name": "fixture/repeat-install", "version": "1.0.0",
            "require": {"fixture/dependency": "1.0.0"},
            "repositories": [{"packagist.org": False}, {"type": "package", "package": {
                "name": "fixture/dependency", "version": "1.0.0", "type": "metapackage",
                "abandoned": "fixture/replacement",
                "funding": [{"url": "https://funding.invalid", "type": "custom"}],
                "description": "Métadonnées",
                "extra": {"zulu": {"two": 2, "one": 1}, "alpha": "https://metadata.invalid"},
            }}],
        }))

        def execute(command, *args, funding="1"):
            result = subprocess.run([*command, *args, *flags], cwd=project,
                                    env=env | {"COMPOSER_FUND": funding},
                                    stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                    check=True, timeout=20)
            return result.stdout

        execute(official, "update", "--no-install", "--no-audit")
        execute(command, "install")
        inventory = project / "vendor/composer/installed.json"
        original = inventory.read_bytes()
        inventories.append(original)
        reports.append([execute(command, "install"), execute(command, "install", "--optimize-autoloader"),
                        execute(command, "install", "--no-autoloader"),
                        execute(command, "install", funding="0")])
        assert inventory.read_bytes() == original
        if label == "native":
            legacy = (json.dumps(json.loads(original), sort_keys=True, indent=2) + "\n").encode()
            inventory.write_bytes(legacy)
            assert execute(command, "install") == reports[-1][0]
            assert inventory.read_bytes() == legacy
    assert inventories[0] == inventories[1]
    assert reports[0] == reports[1], reports
    normal, optimized, suppressed, no_funding = reports[0]
    assert b"1 package you are using is looking for funding." in normal
    assert b"Package fixture/dependency is abandoned" in normal
    assert b"Generating optimized autoload files" in optimized
    assert b"Generating" not in suppressed and b"looking for funding" not in no_funding
    print("Ordered installed inventory, unchanged install diagnostics, optimized autoload and funding matched")


def verify_autoload_bootstrap(root, official, native, env, flags):
    artifacts = ("autoload.php", "composer/autoload_real.php", "composer/autoload_static.php",
                 "composer/autoload_files.php", "composer/autoload_psr4.php",
                 "composer/autoload_namespaces.php", "composer/autoload_classmap.php",
                 "composer/include_paths.php", "composer/platform_check.php")
    snapshots = []
    probe = r"""
        $loader = require 'build/deps/autoload.php';
        $again = require 'build/deps/autoload.php';
        echo json_encode([
            $loader === $again, class_exists('Fixture\\Example'),
            class_exists('Legacy_Example'), class_exists('Legacy\\Dir\\Target'),
            $loader->getUseIncludePath(), $GLOBALS['fixture_bootstrap_count'],
        ]), PHP_EOL;
    """
    for label, command in (("official", official), ("native", native)):
        project = root / f"autoload-bootstrap-{label}"
        project.mkdir()
        config_path = project / "composer.json"
        manifest = {
            "name": "fixture/autoload-bootstrap", "version": "1.0.0",
            "repositories": [{"packagist.org": False}],
            "config": {"vendor-dir": "build/deps", "prepend-autoloader": False,
                       "autoloader-suffix": "FixtureSuffix", "use-include-path": True},
            "require": {"php": ">=8.0"},
            "autoload": {"psr-4": {"Fixture\\": ["src", "lib"], "": "fallback"},
                         "psr-0": {"Legacy_": "src", "Legacy\\Dir\\": "", "": "fallback"},
                         "files": ["startup.php"]},
            "include-path": ["src"],
            "target-dir": "Legacy/Dir",
        }
        config_path.write_text(json.dumps(manifest))
        (project / "src/Legacy").mkdir(parents=True)
        (project / "fallback").mkdir()
        (project / "src/Example.php").write_text("<?php namespace Fixture; class Example {}\n")
        (project / "src/Legacy/Example.php").write_text("<?php class Legacy_Example {}\n")
        (project / "Target.php").write_text("<?php namespace Legacy\\Dir; class Target {}\n")
        (project / "startup.php").write_text("<?php $GLOBALS['fixture_bootstrap_count'] = "
                                             "($GLOBALS['fixture_bootstrap_count'] ?? 0) + 1;\n")

        def execute(command, *args):
            return subprocess.run([*command, *args], cwd=project, env=env,
                                  capture_output=True, check=True, timeout=20).stdout

        def read_artifacts():
            return {name: (project / "build/deps" / name).read_bytes() for name in artifacts}

        execute(official, "update", "--no-install", "--no-audit", *flags)
        execute(command, "install", *flags)
        first = read_artifacts()
        assert b"ComposerAutoloaderInitFixtureSuffix" in first["autoload.php"]
        for php in (official[0], native[0]):
            assert json.loads(execute([php], "-r", probe)) == [True, True, True, True, True, 1]
        del manifest["config"]["autoloader-suffix"]
        config_path.write_text(json.dumps(manifest))
        (project / "composer.lock").unlink()
        execute(command, "dump-autoload", *flags)
        assert not (project / "composer.lock").exists()
        assert read_artifacts() == first
        (project / "build/deps/autoload.php").unlink()
        execute(command, "dump-autoload", *flags)
        random = read_artifacts()
        assert re.search(rb"ComposerAutoloaderInit[a-f0-9]{32}::", random["autoload.php"])
        execute(command, "dump-autoload", *flags)
        assert read_artifacts() == random
        execute(official, "update", "--no-install", "--no-audit", *flags)
        lock_hash = json.loads((project / "composer.lock").read_bytes())["content-hash"]
        (project / "build/deps/autoload.php").unlink()
        execute(command, "dump-autoload", "--classmap-authoritative", "--apcu-prefix=fixture", *flags)
        from_lock = read_artifacts()
        assert f"ComposerAutoloaderInit{lock_hash}::".encode() in from_lock["autoload.php"]
        assert b"$loader->setApcuPrefix('fixture');" in from_lock["composer/autoload_real.php"]
        assert b"$loader->setClassMapAuthoritative(true);" in from_lock["composer/autoload_real.php"]
        snapshots.append((first, from_lock))
    for official_output, native_output in zip(*snapshots):
        assert official_output == native_output, [
            name for name in artifacts if official_output[name] != native_output[name]
        ]
    print("Autoload bootstrap bytes, loader behavior, custom vendor paths and suffix reuse matched")


def verify_installed_versions_refresh(root, official, native, env, flags):
    manifest = {
        "name": "fixture/versions", "type": "project",
        "provide": {"fixture/virtual": "self.version"},
        "repositories": [{"packagist.org": False}, {"type": "package", "package": {
            "name": "fixture/branch", "version": "dev-main", "type": "metapackage",
        }}],
    }

    for implementation, command in (("official", official), ("native", native)):
        project = root / f"installed-versions-{implementation}"
        project.mkdir()
        environment = dict(env, COMPOSER_ROOT_VERSION="1.0.0")

        def execute(command, *args):
            result = subprocess.run([*command, *args, *flags], cwd=project,
                                    env=environment, capture_output=True, text=True)
            assert result.returncode == 0, (command, args, result.stderr)
            return result

        def set_alias(alias):
            data = dict(manifest, require={"fixture/branch": f"dev-main as {alias}"})
            (project / "composer.json").write_text(json.dumps(data))
            execute(official, "update", "--no-install", "--no-audit")

        def check(version, alias):
            result = subprocess.run([official[0], "-r", """
                $data = require 'vendor/composer/installed.php';
                echo json_encode([
                    $data['root']['pretty_version'],
                    $data['versions']['fixture/versions']['pretty_version'],
                    $data['versions']['fixture/virtual']['provided'],
                    $data['versions']['fixture/branch']['aliases'],
                ]);
            """], cwd=project, capture_output=True, text=True, check=True)
            assert json.loads(result.stdout) == [version, version, [version], [alias]], result.stdout

        set_alias("1.0.x-dev")
        execute(command, "install")
        check("1.0.0", "1.0.x-dev")
        inventory = project / "vendor/composer/installed.json"
        before = inventory.read_bytes()

        environment["COMPOSER_ROOT_VERSION"] = "2.0.0"
        set_alias("2.0.x-dev")
        execute(command, "install", "--no-autoloader")
        check("2.0.0", "2.0.x-dev")
        assert inventory.read_bytes() == before

        environment["COMPOSER_ROOT_VERSION"] = "3.0.0"
        for option in ("--download-only", "--dry-run"):
            execute(command, "install", option)
            check("2.0.0", "2.0.x-dev")
        execute(command, "install")
        check("3.0.0", "2.0.x-dev")
        assert inventory.read_bytes() == before

        if implementation == "native":
            versions = project / "vendor/composer/installed.php"
            stamp = versions.stat().st_mtime_ns
            identity = inventory.stat().st_ino
            execute(command, "install")
            assert versions.stat().st_mtime_ns == stamp
            assert inventory.stat().st_ino == identity

            # Preserve native metadata refreshes even when only non-version fields change.
            lock = project / "composer.lock"
            original = lock.read_bytes()
            data = json.loads(original)
            data["packages"][0]["extra"] = {"fixture": ["a new value"]}
            lock.write_text(json.dumps(data))
            execute(command, "install")
            assert json.loads(inventory.read_bytes())["packages"][0]["extra"] == {
                "fixture": ["a new value"],
            }
            lock.write_bytes(original)
            execute(command, "install")
            assert inventory.read_bytes() == before

            data = json.loads(before)
            data["packages"][0]["installation-source"] = "dist"
            inventory.write_text(json.dumps(data))
            execute(command, "install")
            assert inventory.read_bytes() == before
    print("Repeated installs refreshed root versions, virtual providers and aliases without replacing the inventory")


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


def verify_partial_update(root, official, native, run, flags):
    def package(name, revision, **kwargs):
        return dict(name="fixture/" + name, version=f"{revision}.0.0", type="metapackage", **kwargs)

    old = [
        package("application", 1, require={"fixture/transitive": "^1", "fixture/direct": "*"}),
        package("transitive", 1),
        package("direct", 1),
        package("unrelated", 1, description="only present in the old repository"),
    ]
    new = [
        old[0],
        package("application", 2, require={"fixture/transitive": "^2", "fixture/direct": "*"}),
        old[1],
        package("transitive", 2),
        package("direct", 2),
        package("unrelated", 2),
    ]
    manifest = {
        "name": "fixture/partial",
        "require": {"fixture/application": "*", "fixture/direct": "*", "fixture/unrelated": "*"},
        "repositories": [{"packagist.org": False}, {"type": "package", "package": old}],
    }
    for index, (args, expected) in enumerate([
        (["fixture/application"], (1, 1, 1, 1)),
        (["fixture/application", "-w"], (2, 2, 1, 1)),
        (["fixture/application", "-W"], (2, 2, 2, 1)),
        (["fixture/app*", "--with-all-dependencies"], (2, 2, 2, 1)),
        (["fixture/missing"], (1, 1, 1, 1)),
    ]):
        locks = []
        for label, command in (("official", official), ("rust", native)):
            project = root / f"partial-{index}-{label}"
            project.mkdir()
            config = project / "composer.json"
            lock = project / "composer.lock"
            manifest["repositories"][1]["package"] = old
            config.write_text(json.dumps(manifest))
            common = [*command, "update", "--no-install", "--no-audit", *flags]
            run([*common, *args], project, expected=3)
            assert not lock.exists()
            run(common, project)
            before = lock.read_bytes()
            manifest["repositories"][1]["package"] = new
            config.write_text(json.dumps(manifest))
            run([*common, "--dry-run", *args], project)
            assert lock.read_bytes() == before
            run([*common, *args], project)
            actual = json.loads(lock.read_bytes())
            snapshots = {package["name"]: package for package in actual["packages"]}
            names = ("application", "transitive", "direct", "unrelated")
            assert tuple(snapshots[f"fixture/{name}"]["version"] for name in names) == tuple(
                f"{value}.0.0" for value in expected
            )
            assert snapshots["fixture/unrelated"]["description"] == old[-1]["description"]
            locks.append(actual)
        assert locks[0] == locks[1], (args, locks)

    print("Partial updates, wildcard selection, transitive flags and locked metadata matched")


def verify_temporary_constraints(root, official, native, run, flags):
    def package(name, version, **metadata):
        return dict(name=f"fixture/{name}", version=version, type="metapackage", **metadata)

    manifest = {
        "name": "fixture/temporary",
        "require": {"fixture/application": "^1", "fixture/unrelated": "*"},
        "repositories": [
            {"packagist.org": False},
            {"type": "package", "package": [
                package("application", "1.0.0", require={"fixture/transitive": "^1"}),
                package("application", "1.1.0", require={"fixture/transitive": "^1"}),
                package("application", "1.2.0-beta1", require={"fixture/transitive": "^1"}),
                package("transitive", "1.0.0"),
                package("transitive", "1.1.0"),
                package("unrelated", "1.0.0"),
                package("unrelated", "2.0.0"),
                package("unused", "1.0.0"),
            ]},
        ],
    }
    scenarios = [
        (["--with", "fixture/transitive:1.0.0"], ("1.1.0", "1.0.0", "2.0.0")),
        (["--with=fixture/app*:1.0.0"], ("1.0.0", "1.1.0", "2.0.0")),
        (["fixture/application:1.0.0"], ("1.0.0", "1.1.0", "1.0.0")),
        (["fixture/application:1.0.0", "--with=fixture/application:1.1.0"], ("1.0.0", "1.1.0", "1.0.0")),
        (["fixture/application=1.0.0"], ("1.0.0", "1.1.0", "1.0.0")),
        (["--with", "fixture/application:>=1.0 <3"], ("1.1.0", "1.1.0", "2.0.0")),
        (["--with", "fixture/application:1.2.0-beta1"], ("1.2.0-beta1", "1.1.0", "2.0.0")),
        (["--with", "fixture/unused:1.0.0"], ("1.1.0", "1.1.0", "2.0.0")),
        (["--with", "fixture/application:^2"], 1),
        (["fixture/app*:^2"], 1),
    ]
    source = json.dumps(manifest).encode()
    for index, (args, expected) in enumerate(scenarios):
        locks = []
        for label, command in (("official", official), ("rust", native)):
            project = root / f"temporary-{index}-{label}"
            project.mkdir()
            config = project / "composer.json"
            lock = project / "composer.lock"
            config.write_bytes(source)
            common = [*command, "update", "--no-install", "--no-audit", *flags]
            run([*common, "--with", "fixture/unrelated:1.0.0"], project)
            before = lock.read_bytes()
            if isinstance(expected, int):
                run([*common, *args], project, expected=expected)
                assert lock.read_bytes() == before
            else:
                run([*common, "--dry-run", *args], project)
                assert lock.read_bytes() == before
                run([*common, *args], project)
                actual = json.loads(lock.read_bytes())
                assert tuple(p["version"] for p in actual["packages"]) == expected, (args, actual)
                locks.append(actual)
            assert config.read_bytes() == source
        if locks:
            assert locks[0] == locks[1], (args, locks)

    print("Temporary full and partial update constraints, dry runs and lock preservation matched")


def verify_update_scope(root, official, native, run, flags):
    def package(name, version, **metadata):
        return dict(name=f"fixture/{name}", version=version, type="metapackage", **metadata)

    old = [
        package("app", "1.1.2", require={"fixture/child": "*"}),
        package("branch", "1.1.x-dev"),
        package("child", "1.2.2"),
        package("tool", "3.2.1"),
    ]
    new = [
        *old,
        package("app", "1.1.1"),
        package("app", "1.1.3", require={"fixture/child": "^1.2.3", "fixture/added": "*"}),
        package("app", "1.2.0", require={"fixture/child": "*"}),
        package("branch", "2.1.x-dev"),
        package("child", "1.2.3"),
        package("child", "2.0.0"),
        package("added", "2.0.0"),
        package("tool", "3.2.2"),
        package("tool", "4.0.0"),
    ]

    def config(packages):
        return json.dumps({
            "name": "fixture/update-scope",
            "require": {"fixture/app": "*", "fixture/branch": "*@dev"},
            "require-dev": {"fixture/tool": "*"},
            "repositories": [{"packagist.org": False}, {"type": "package", "package": packages}],
        }).encode()

    scenarios = [
        (["--patch-only"], ("1.1.3", "2.1.x-dev", "1.2.3", "3.2.2", "2.0.0")),
        (["--patch-only", "--with=fixture/app:1.1.2"], ("1.1.2", "2.1.x-dev", "1.2.3", "3.2.2", None)),
        (["--patch-only", "--with=fixture/app:1.1.1"], 2),
        (["--patch-only", "fixture/app", "-w"], ("1.1.3", "1.1.x-dev", "1.2.3", "3.2.1", "2.0.0")),
        (["--root-reqs"], ("1.2.0", "2.1.x-dev", "1.2.2", "4.0.0", None)),
        (["--root-reqs", "--no-dev"], ("1.2.0", "2.1.x-dev", "1.2.2", "3.2.1", None)),
        (["--root-reqs", "fixture/app", "fixture/child"], ("1.2.0", "1.1.x-dev", "1.2.2", "3.2.1", None)),
        (["--root-reqs", "fixture/app", "-w"], ("1.2.0", "1.1.x-dev", "2.0.0", "3.2.1", None)),
    ]
    locks = {}
    for label, command in (("official", official), ("rust", native)):
        project = root / f"update-scope-{label}"
        project.mkdir()
        manifest = project / "composer.json"
        lock = project / "composer.lock"
        common = [*command, "update", "--no-install", "--no-audit", *flags]
        manifest.write_bytes(config(old))
        run([*common, "--patch-only"], project, expected=1)
        assert not lock.exists()
        run(common, project)
        original = lock.read_bytes()
        source = config(new)
        manifest.write_bytes(source)
        for index, (args, expected) in enumerate(scenarios):
            lock.write_bytes(original)
            if isinstance(expected, int):
                run([*common, *args], project, expected=expected)
                assert lock.read_bytes() == original
            else:
                run([*common, "--dry-run", *args], project)
                assert lock.read_bytes() == original
                run([*common, *args], project)
                actual = json.loads(lock.read_bytes())
                packages = {
                    package["name"]: package["version"]
                    for section in ("packages", "packages-dev")
                    for package in actual[section]
                }
                names = ("app", "branch", "child", "tool", "added")
                assert tuple(packages.get("fixture/" + name) for name in names) == expected, (
                    args, packages
                )
                if label == "official":
                    locks[index] = actual
                else:
                    assert locks[index] == actual, (args, locks[index], actual)
            assert manifest.read_bytes() == source

    print("Patch-only and direct-requirement updates matched, including partial and dev selections")


def verify_path_repository(root, official, native, run, flags):
    sources = {
        "linked": {
            "version": "1.2.3",
            "autoload": {"psr-4": {"Fixture\\": "src/"}, "classmap": ["."]},
            "bin": ["cli.php"],
            "config": {"sort-packages": True},
        },
        "mirror": {"version": "1.0.0"},
        "unversioned": {},
        "revisioned": {},
    }
    roots = {}
    locks = {}
    inventories = {}
    for label, command in (("official", official), ("rust", native)):
        project = root / f"path-{label}"
        project.mkdir()
        roots[label] = project
        for name, metadata in sources.items():
            path = project / "packages" / name
            (path / "src").mkdir(parents=True)
            (path / "composer.json").write_text(json.dumps({"name": f"fixture/{name}", **metadata}))
            (path / "src" / "Value.php").write_text("<?php namespace Fixture; class Value { const N = 42; }")
            (path / "ignored.txt").write_text("skip this")
            (path / ".gitattributes").write_text("ignored.txt export-ignore\n")
            if name != "revisioned":
                (path / ".git").mkdir()
        (project / "packages" / "linked" / "cli.php").write_text("<?php echo 'path bin';")
        vcs = project / "packages" / "revisioned"
        git = ["git", "-C", str(vcs)]
        subprocess.run([*git, "init", "-b", "2.7", "-q"], check=True)
        subprocess.run([*git, "add", "."], check=True)
        subprocess.run(
            [*git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
             "-c", "commit.gpgsign=false", "commit", "-qm", "Path repository"],
            env=dict(os.environ, GIT_AUTHOR_DATE="2026-01-01T00:00:00Z",
                     GIT_COMMITTER_DATE="2026-01-01T00:00:00Z"), check=True,
        )
        revision = subprocess.check_output([*git, "rev-parse", "HEAD"], text=True).strip()

        config = {
            "name": "fixture/paths",
            "require": {**{f"fixture/{name}": "*" for name in sources}, "fixture/revisioned": "2.7.x-dev"},
            "config": {"vendor-dir": "build/vendor"},
            "repositories": [
                {"packagist.org": False},
                {"type": "path", "url": "./packages/{linked,unversioned}/", "options": {
                    "reference": "config", "versions": {"fixture/unversioned": "3.4.5"},
                }},
                {"type": "path", "url": "packages/revisioned", "options": {"relative": False}},
                {"type": "path", "url": "packages/mirror", "options": {
                    "symlink": False, "reference": "none",
                }},
            ],
        }
        manifest = project / "composer.json"
        manifest.write_text(json.dumps(config))
        run([*command, "update", "--no-audit", "-o", *flags], project)
        lock = project / "composer.lock"
        locks[label] = lock.read_bytes()
        locked_git = next(p for p in json.loads(locks[label])["packages"] if p["name"] == "fixture/revisioned")
        assert locked_git["version"] == "2.7.x-dev", locked_git
        assert locked_git["dist"]["reference"] == revision, locked_git

        vendor = project / "build" / "vendor"
        for name in ("linked", "unversioned"):
            link = vendor / "fixture" / name
            assert link.is_symlink()
            assert link.resolve() == (project / "packages" / name).resolve()
            assert os.readlink(link) == f"../../../packages/{name}/", os.readlink(link)
        absolute = vendor / "fixture" / "revisioned"
        assert os.readlink(absolute) == str(vcs.resolve()) + "/"
        mirrored = vendor / "fixture" / "mirror"
        assert mirrored.is_dir() and not mirrored.is_symlink()
        assert (mirrored / "composer.json").is_file()
        assert not (mirrored / "ignored.txt").exists()
        assert not (mirrored / ".git").exists()
        assert (mirrored / ".gitattributes").is_file()
        assert run([official[0], str(vendor / "bin" / "cli.php")], project) == "path bin"
        assert run([official[0], "-r", r'require "build/vendor/autoload.php"; echo Fixture\Value::N;'], project) == "42"
        run([*command, "install", "-o", *flags], project)
        assert lock.read_bytes() == locks[label]
        inventories[label] = json.loads((vendor / "composer" / "installed.json").read_bytes())

    assert inventories["official"] == inventories["rust"], inventories
    assert json.loads(locks["official"]) == json.loads(locks["rust"]), {
        label: json.loads(data) for label, data in locks.items()
    }
    for producer, consumer, command in (("official", "rust", native), ("rust", "official", official)):
        project = roots[consumer]
        lock = project / "composer.lock"
        lock.write_bytes(locks[producer])
        vendor = project / "build" / "vendor"
        shutil.rmtree(vendor)
        run([*command, "-d", str(project), "install", "--download-only", *flags], root)
        assert not (vendor / "fixture").exists()
        run([*command, f"--working-dir={project}", "install", "-o", *flags], root)
        assert run([official[0], "-r", r'require "build/vendor/autoload.php"; echo Fixture\Value::N;'], project) == "42"
        assert lock.read_bytes() == locks[producer]
        source = project / "packages" / "mirror" / "composer.json"
        metadata = json.loads(source.read_bytes())
        metadata["version"] = "1.0.1"
        source.write_text(json.dumps(metadata))
        run([*command, "update", "fixture/mirror", "--no-audit", "-o", *flags], project)
        assert json.loads((vendor / "fixture" / "mirror" / "composer.json").read_bytes())["version"] == "1.0.1"
        assert run([official[0], str(vendor / "bin" / "cli.php")], project) == "path bin"

    print("Path repository locks, relative symlinks, mirrors, autoload and two-way install matched")


def verify_require(root, official, native, run, flags):
    def package(name, version, **extra):
        return {"name": f"fixture/{name}", "version": version, "type": "metapackage", **extra}

    manifest = {
        "name": "fixture/require-project", "type": "project",
        "require": {"fixture/base": "*"},
        "repositories": [{"packagist.org": False}, {"type": "package", "package": [
            package("base", "1.0.0"), package("base", "2.0.0"),
            package("feature", "1.1.0", require={"fixture/base": "^1"}),
            package("feature", "1.2.0", require={"fixture/base": "^2"}),
            package("tool", "0.3.2"),
            package("other", "3.0.0", require={"fixture/base": "^9"}),
        ]}],
    }
    snapshots = {}
    for label, command in (("official", official), ("rust", native)):
        project = root / f"require-{label}"
        project.mkdir()
        config = project / "composer.json"
        lock = project / "composer.lock"
        config.write_text(json.dumps(manifest, indent=4) + "\n")
        run([*command, "update", "--with=fixture/base:1.0.0", "--no-install", "--no-audit", *flags], project)
        before = (config.read_bytes(), lock.read_bytes())
        common = [*command, "require", "--no-audit", *flags]
        run([*common, "fixture/feature", "--dry-run"], project)
        assert (config.read_bytes(), lock.read_bytes()) == before
        run([*common, "fixture/other:3.0.0"], project, expected=2)
        assert (config.read_bytes(), lock.read_bytes()) == before

        run([*common, "fixture/feature"], project)
        assert json.loads(config.read_bytes())["require"]["fixture/feature"] == "^1.1"
        packages = json.loads(lock.read_bytes())["packages"]
        assert {p["name"]: p["version"] for p in packages} == {
            "fixture/base": "1.0.0", "fixture/feature": "1.1.0",
        }
        run([*common, "fixture/feature:^1.2", "-W", "--no-install"], project)
        assert json.loads(lock.read_bytes())["packages"][0]["version"] == "2.0.0"

        run([*common, "fixture/feature:^1.2", "--dev", "--no-install"], project)
        current = json.loads(config.read_bytes())
        assert current["require"] == {"fixture/base": "*"}
        assert current["require-dev"] == {"fixture/feature": "^1.2"}
        current_lock = lock.read_bytes()
        run([*common, "fixture/tool", "--fixed", "--dev", "--no-update", "--sort-packages"], project)
        current = json.loads(config.read_bytes())
        assert current["require-dev"] == {"fixture/feature": "^1.2", "fixture/tool": "0.3.2"}
        assert lock.read_bytes() == current_lock

        run([*common, "fixture/tool:^0.3", "--dev"], project)
        current = json.loads(config.read_bytes())
        assert current["require-dev"]["fixture/tool"] == "^0.3"
        snapshots[label] = (current, json.loads(lock.read_bytes()), vendor_snapshot(project / "vendor", True))

    assert snapshots["official"] == snapshots["rust"]
    for event in ("pre-update-cmd", "post-update-cmd"):
        published = event == "post-update-cmd"
        for label, command in (("official", official), ("rust", native)):
            project = root / f"require-hooks-{event}-{label}"
            project.mkdir()
            source = dict(manifest, scripts={event: "@php exit.php"})
            original = json.dumps(source).encode()
            config = project / "composer.json"
            config.write_bytes(original)
            (project / "exit.php").write_text("<?php exit(17);")
            run([*command, "require", "fixture/tool:0.3.2", "--no-audit",
                 "--no-plugins", "--no-interaction"], project, expected=17)
            assert (project / "composer.lock").exists() == published
            assert (project / "vendor" / "composer" / "installed.json").exists() == published
            if published:
                assert json.loads(config.read_bytes())["require"]["fixture/tool"] == "0.3.2"
            else:
                assert config.read_bytes() == original
    print("Explicit and inferred require, partial updates, dev migration and failure rollback matched")


def verify_remove(root, official, native, run, flags):
    def package(name, **extra):
        return {"name": f"fixture/{name}", "version": "1.0.0", "type": "metapackage", **extra}

    manifest = {
        "name": "fixture/remove-project",
        "require": {
            "fixture/app": "*", "fixture/keeper": "*", "fixture/shared": "*", "fixture/spare": "*",
        },
        "require-dev": {"fixture/tool": "*"},
        "config": {"allow-plugins": {"fixture/app": True}},
        "repositories": [{"packagist.org": False}, {"type": "package", "package": [
            package("app", require={"fixture/child": "*", "fixture/shared": "*"}),
            package("keeper", require={"fixture/shared": "*"}),
            package("child"), package("shared"), package("spare"), package("tool"),
        ]}],
    }
    snapshots = {}
    for label, command in (("official", official), ("rust", native)):
        project = root / f"remove-{label}"
        project.mkdir()
        config = project / "composer.json"
        lock = project / "composer.lock"
        vendor = project / "vendor"
        config.write_text(json.dumps(manifest, indent=4) + "\n")
        run([*command, "update", "--no-audit", *flags], project)
        before = (config.read_bytes(), lock.read_bytes(), vendor_snapshot(vendor, True))
        common = [*command, "remove", "--no-audit", *flags]
        run([*common, "fixture/app", "--dry-run"], project)
        assert (config.read_bytes(), lock.read_bytes(), vendor_snapshot(vendor, True)) == before

        broken = json.loads(config.read_bytes())
        broken["require"]["fixture/missing"] = "*"
        config.write_text(json.dumps(broken))
        original = config.read_bytes()
        run([*common, "fixture/app"], project, expected=2)
        assert config.read_bytes() == original
        assert lock.read_bytes() == before[1]
        assert vendor_snapshot(vendor, True) == before[2]
        config.write_bytes(before[0])

        run([*common, "fixture/app"], project)
        assert "allow-plugins" not in json.loads(config.read_bytes()).get("config", {})
        assert {p["name"] for p in json.loads(lock.read_bytes())["packages"]} == {
            "fixture/keeper", "fixture/shared", "fixture/spare",
        }
        run([*common, "fixture/shared"], project, expected=2)
        assert "fixture/shared" not in json.loads(config.read_bytes())["require"]
        assert any(p["name"] == "fixture/shared" for p in json.loads(lock.read_bytes())["packages"])

        previous_lock = lock.read_bytes()
        run([*common, "fixture/spa*", "--no-update"], project)
        assert "fixture/spare" not in json.loads(config.read_bytes())["require"]
        assert lock.read_bytes() == previous_lock
        run([*common, "--unused"], project)
        assert {p["name"] for p in json.loads(lock.read_bytes())["packages"]} == {
            "fixture/keeper", "fixture/shared",
        }
        run([*common, "--dev", "fixture/to*"], project)
        assert "require-dev" not in json.loads(config.read_bytes())
        assert json.loads(lock.read_bytes())["packages-dev"] == []
        snapshots[label] = (
            json.loads(config.read_bytes()), json.loads(lock.read_bytes()), vendor_snapshot(vendor, True)
        )
    assert snapshots["official"] == snapshots["rust"]
    print("Removal, dependent-package retention, unused locks and failure rollback matched")


def verify_refresh(root, official, native, run, flags):
    def package(name, version, **extra):
        return dict(name=f"fixture/{name}", version=version, type="metapackage", **extra)

    old_ref, new_ref = "a" * 40, "b" * 40
    old_repo = [
        package("linked", "1.0.0", description="original",
                source={"type": "git", "url": "https://example.test/old.git", "reference": old_ref},
                dist={"type": "zip", "url": f"https://api.github.com/repos/old/test/zipball/{old_ref}",
                      "reference": old_ref}),
        package("dev", "1.0.0"),
        package("retained", "1.0.0", description="not available from the repository now"),
    ]
    new_repo = [
        package("linked", "1.0.0", description="republished",
                source={"type": "git", "url": "https://example.test/new.git", "reference": new_ref},
                dist={"type": "zip", "url": f"https://api.github.com/repos/new/test/zipball/{new_ref}",
                      "reference": new_ref}),
        package("linked", "2.0.0"),
        package("dev", "1.0.0", description="refreshed metadata"),
        old_repo[2],
    ]
    snapshots = {}
    for label, command in (("official", official), ("rust", native)):
        project = root / f"refresh-{label}"
        project.mkdir()
        config, lock = project / "composer.json", project / "composer.lock"
        manifest = {
            "name": "fixture/refresh",
            "require": {"fixture/linked": "*", "fixture/retained": "*"},
            "require-dev": {"fixture/dev": "*"},
            "repositories": [{"packagist.org": False}, {"type": "package", "package": old_repo}],
        }
        config.write_text(json.dumps(manifest))
        common = [*command, "update", "--no-install", "--no-audit", *flags]
        run([*common, "--lock"], project, expected=3)
        run(common, project)
        before = lock.read_bytes()

        manifest["repositories"][1]["package"] = new_repo
        manifest["require"] = {"fixture/dev": "*", "fixture/absent": "*", "php": ">=99"}
        del manifest["require-dev"]
        source = json.dumps(manifest).encode()
        config.write_bytes(source)
        run([*common, "--lock", "--dry-run"], project)
        assert lock.read_bytes() == before
        run([*common, "lock"], project)
        changed = lock.read_bytes()
        refreshed = json.loads(changed)
        assert refreshed["packages-dev"] == []
        entries = {p["name"]: p for p in refreshed["packages"]}
        assert set(entries) == {"fixture/linked", "fixture/dev", "fixture/retained"}
        assert entries["fixture/linked"]["version"] == "1.0.0"
        assert entries["fixture/linked"]["description"] == "original"
        assert entries["fixture/linked"]["dist"]["reference"] == old_ref
        assert entries["fixture/linked"]["dist"]["url"].endswith(f"/new/test/zipball/{old_ref}")
        assert entries["fixture/linked"]["source"]["url"].endswith("/new.git")
        assert entries["fixture/dev"]["description"] == "refreshed metadata"
        assert entries["fixture/retained"] == old_repo[2]
        assert refreshed["platform"] == {"php": ">=99"}
        assert refreshed["content-hash"] != json.loads(before)["content-hash"]
        assert config.read_bytes() == source
        run([*common, "--lock"], project)
        assert lock.read_bytes() == changed

        run([*command, "update", "--lock", "--no-audit", *flags], project)
        assert lock.read_bytes() == changed
        assert (project / "vendor" / "composer" / "installed.json").is_file()

        manifest["repositories"][1]["package"] = [*new_repo[:3], package("retained", "2.0.0")]
        config.write_text(json.dumps(manifest))
        run([*common, "--lock"], project, expected=2)
        assert lock.read_bytes() == changed

        manifest["repositories"][1]["package"] = new_repo[:3]
        config.write_text(json.dumps(manifest))
        run([*common, "--lock"], project, expected=2)
        assert lock.read_bytes() == changed

        bad = {**new_repo[2], "require": {"php": ">=99"}}
        manifest["repositories"][1]["package"] = [*new_repo[:2], bad, new_repo[3]]
        config.write_text(json.dumps(manifest))
        run([*common, "--lock"], project, expected=2)
        assert lock.read_bytes() == changed
        snapshots[label] = refreshed
    assert snapshots["official"] == snapshots["rust"]
    print("Lock refresh metadata, immutable versions and references, and failed refresh rollback matched")


def verify_binary_proxies(root, official, native, run, flags):
    archive = root / "with-binaries.zip"
    with zipfile.ZipFile(archive, "w") as payload:
        payload.writestr("pkg/tools/real.php", '#!/usr/bin/env -S php -d display_errors=1\n<?php echo "php";')
        payload.writestr("pkg/tools/shell", "#!/bin/sh\nprintf 'shell %s' \"$1\"\n")
        payload.writestr("pkg/tools/windows.bat", "@ECHO OFF\r\nECHO batch\r\n")
        alias = zipfile.ZipInfo("pkg/tools/alias")
        alias.create_system = 3
        alias.external_attr = (stat.S_IFLNK | 0o777) << 16
        payload.writestr(alias, "real.php")

    for mode in ("proxy", "full"):
        outputs = {}
        for label, command in (("official", official), ("rust", native)):
            project = root / f"binaries-{mode}-{label}"
            project.mkdir()
            manifest = {
                "name": "fixture/binary-generator",
                "require": {"fixture/binaries": "*"},
                "config": {"vendor-dir": "deps/vendor", "bin-dir": "deps/vendor/tools/bin", "bin-compat": mode},
                "repositories": [
                    {"packagist.org": False},
                    {"type": "package", "package": {
                        "name": "fixture/binaries", "version": "1.0.0",
                        "dist": {"type": "zip", "url": archive.as_uri()},
                        "bin": ["tools/alias", "tools/shell", "tools/windows.bat"],
                    }},
                ],
            }
            (project / "composer.json").write_text(json.dumps(manifest))
            run([*command, "update", "--no-audit", *flags], project)
            directory = project / manifest["config"]["bin-dir"]
            outputs[label] = {
                path.name: (path.read_bytes(), stat.S_IMODE(path.stat().st_mode))
                for path in directory.iterdir()
            }
            expected = {"alias", "shell", "windows.bat"}
            if mode == "full":
                expected.update(("alias.bat", "shell.bat"))
            assert outputs[label].keys() == expected
            assert b"/fixture/binaries/tools/alias" in outputs[label]["alias"][0]
            assert run([official[0], str(directory / "alias")], project) == "php"
            assert run([str(directory / "shell"), "two words"], project) == "shell two words"
            run([*command, "remove", "fixture/binaries", "--no-audit", *flags], project)
            assert not directory.exists() or not list(directory.iterdir())
        assert outputs["official"] == outputs["rust"], mode
    print("PHP, shell, batch, symlink and removal behavior for executable proxies matched")


def verify_create_project(root, official, native, run, flags):
    fixture = root / "template-source"
    fixture.mkdir()
    manifest = {
        "name": "fixture/project",
        "type": "project",
        "require": {"fixture/runtime": "*"},
        "require-dev": {"fixture/testing": "*"},
        "repositories": [{"packagist.org": False}, {"type": "package", "package": [
            {"name": f"fixture/{name}", "type": "metapackage", "version": "1.0.0"}
            for name in ("runtime", "testing", "extra")
        ]}],
        "scripts": {event: f"@php hook.php {event}" for event in (
            "post-root-package-install", "pre-install-cmd", "post-install-cmd",
            "pre-update-cmd", "post-update-cmd", "post-create-project-cmd",
        )},
    }
    (fixture / "composer.json").write_text(json.dumps(manifest))
    (fixture / "hook.php").write_text(
        "<?php file_put_contents('events', $argv[1].':'.getenv('COMPOSER_ROOT_VERSION').PHP_EOL, FILE_APPEND);"
    )
    run([*official, "update", "--no-install", "--no-audit", *flags], fixture)
    archive = root / "project-template.zip"
    with zipfile.ZipFile(archive, "w") as stream:
        for name in ("composer.json", "composer.lock", "hook.php"):
            stream.write(fixture / name, f"template/{name}")
    repository = {"type": "package", "package": [
        {"name": "fixture/project", "version": version, "type": "project",
         "dist": {"type": "zip", "url": archive.as_uri()}, **metadata}
        for version, metadata in [("1.0.0", {}), ("1.1.0", {}), ("2.0.0", {"require": {"php": ">=99"}})]
    ]}
    outputs = {}
    for label, command in (("official", official), ("rust", native)):
        cwd = root / f"create-{label}"
        cwd.mkdir()
        project = cwd / "child"
        project.mkdir()  # An existing empty destination is valid.
        args = [*command, "create-project", "--no-audit", "--repository", json.dumps(repository),
                *[flag for flag in flags if flag != "--no-scripts"]]
        run([*args, "fixture/project", "child", "--no-dev"], cwd)
        assert (project / "composer.json").read_bytes() == (fixture / "composer.json").read_bytes()
        assert (project / "composer.lock").read_bytes() == (fixture / "composer.lock").read_bytes()
        assert (project / "events").read_text().splitlines() == [
            f"{event}:1.1.0" for event in manifest["scripts"] if "update" not in event
        ]
        outputs[label] = vendor_snapshot(project / "vendor", True)
        run([*args, "fixture/project", "child"], cwd, expected=1)
        assert (project / "composer.lock").read_bytes() == (fixture / "composer.lock").read_bytes()

        run([*args, "fixture/project:1.0.0", "modified", "--require=fixture/extra:^1",
             "--add-repository", "--no-install"], cwd)
        modified = cwd / "modified"
        actual = json.loads((modified / "composer.json").read_bytes())
        assert actual["require"]["fixture/extra"] == "^1"
        assert actual["repositories"][0] == repository
        assert not (modified / "composer.lock").exists() and not (modified / "vendor").exists()
        assert (modified / "events").read_text().splitlines() == [
            "post-root-package-install:1.0.0", "post-create-project-cmd:1.0.0",
        ]
        run([*args, "fixture/project:1.0.0", "resolved", "--require=fixture/extra:^1"], cwd)
        resolved = cwd / "resolved"
        assert {entry["name"] for entry in json.loads((resolved / "composer.lock").read_bytes())["packages"]} == {
            "fixture/runtime", "fixture/extra",
        }
        assert (resolved / "events").read_text().splitlines() == [
            f"{event}:1.0.0" for event in manifest["scripts"] if event not in ("pre-install-cmd", "post-install-cmd")
        ]

    assert outputs["official"] == outputs["rust"]
    print("Project archive selection, locked installation, scripts and no-install options matched")


def verify_check_platform(root, official, native, run, flags):
    project = root / "check-platform"
    project.mkdir()
    manifest = {
        "name": "fixture/platform-check", "type": "project",
        "require": {"fixture/runtime": "*", "ext-virtual-fixture": "^1", "php": "^99"},
        "require-dev": {"ext-missing-fixture-dev": "^2"},
        "config": {"platform": {"php": "99.1.0", "ext-missing-fixture-dev": "2.0.0"}},
        "repositories": [{"packagist.org": False}, {"type": "package", "package": {
            "name": "fixture/runtime", "version": "1.0.0", "type": "metapackage",
            "provide": {"ext-virtual-fixture": "1.2"},
            "require": {"composer-runtime-api": "^2", "lib-zlib": "*"},
        }}],
    }
    config = project / "composer.json"
    config.write_text(json.dumps(manifest))
    run([*official, "update", "--no-audit", "--ignore-platform-reqs", *flags], project)
    before = (config.read_bytes(), (project / "composer.lock").read_bytes())
    scenarios = [
        (["--lock"], 2),
        (["--lock", "--no-dev"], 1),
        ([], 2),
        (["--no-dev"], 1),
    ]
    for args, expected in scenarios:
        outputs = []
        for command in (official, native):
            rows = json.loads(run([*command, "check-platform-reqs", "--format=json", *args, *flags],
                                  project, expected=expected))
            indexed = {row["name"]: row for row in rows}
            assert indexed["php"]["status"] == "failed"
            assert indexed["php"]["version"] != "99.1.0"
            assert indexed["ext-virtual-fixture"]["provider"] == "provided by fixture/runtime"
            assert indexed["lib-zlib"]["status"] == "success"
            if "--no-dev" not in args:
                row = indexed["ext-missing-fixture-dev"]
                assert row["status"] == "missing"
                assert row["failed_requirement"]["type"] == "requires (for development)"
            else:
                assert "ext-missing-fixture-dev" not in indexed
            # The two executables carry different PHP and library builds.
            for name in ("php", "lib-zlib"):
                indexed[name]["version"] = "<runtime>"
            outputs.append(rows)
        assert outputs[0] == outputs[1], (args, outputs)
        assert (config.read_bytes(), (project / "composer.lock").read_bytes()) == before

    shutil.rmtree(project / "vendor")
    manifest["require"].pop("php")
    manifest["require"]["ext-missing-fixture-prod"] = "^4"
    config.write_text(json.dumps(manifest))
    lock_path = project / "composer.lock"
    lock = json.loads(lock_path.read_bytes())
    lock["packages"][0]["require"].pop("lib-zlib")
    lock_path.write_text(json.dumps(lock))
    args = ["check-platform-reqs", "--no-dev", *flags]
    results = [run([*command, *args], project, expected=2) for command in (official, native)]
    assert results[0] == results[1], results
    print("Platform JSON and text, actual runtime, library, provider and dev filtering matched")


def verify_library_requirements(root, official, native, run, flags):
    missing = "lib-fixture-missing"
    scenarios = [
        ("linked", {"lib-zlib": ">=1"}, {}, {}, [], 0),
        ("missing", {missing: "*"}, {}, {}, [], 2),
        ("wrong-version", {"lib-zlib": ">=999"}, {}, {}, [], 2),
        ("override", {missing: "^1"}, {}, {missing: "1.2.3"}, [], 0),
        ("disabled", {"lib-zlib": "*"}, {}, {"lib-zlib": False}, [], 2),
        ("ignore", {missing: "*"}, {}, {}, [f"--ignore-platform-req={missing}"], 0),
        ("upper-bound", {"lib-zlib": "<1"}, {}, {}, ["--ignore-platform-req=lib-zlib+"], 0),
        ("conflict", {}, {"lib-zlib": ">=1"}, {}, [], 2),
        ("ignore-conflict", {}, {"lib-zlib": ">=1"}, {}, ["--ignore-platform-req=lib-zlib"], 0),
    ]
    for scenario, requires, conflicts, overrides, extra, expected in scenarios:
        manifest = {
            "name": "fixture/library-requirement", "type": "project",
            "require": {"fixture/runtime": "*"},
            "config": {"platform": overrides},
            "repositories": [{"packagist.org": False}, {"type": "package", "package": {
                "name": "fixture/runtime", "version": "1.0.0", "type": "metapackage",
                "require": requires, "conflict": conflicts,
            }}],
        }
        locks = []
        for implementation, command in (("official", official), ("native", native)):
            project = root / f"library-{scenario}-{implementation}"
            project.mkdir()
            (project / "composer.json").write_text(json.dumps(manifest))
            lock = project / "composer.lock"
            update = [*command, "update", "--no-install", "--no-audit", *flags]
            run([*update, *extra], project, expected=expected)
            if expected:
                assert not lock.exists()
                run([*update, "--ignore-platform-reqs"], project)
            original = lock.read_bytes()
            locks.append(json.loads(original))
            run([*command, "install", *flags, *extra], project, expected=expected)
            assert (project / "vendor").exists() == (expected == 0)
            assert lock.read_bytes() == original
        assert locks[0] == locks[1], (scenario, locks)
    print("Library requirements, conflicts, platform overrides and ignore flags matched")


def verify_run_script(root, official, native, env):
    project = root / "run-scripts"
    project.mkdir()
    manifest = {
        "name": "fixture/run-scripts",
        "scripts": {
            "check": ["@putenv SCRIPT_VALUE=shared", "@probe first @additional_args last",
                      "@probe fixed @no_additional_args"],
            "probe": "@php probe.php",
            "post-install-cmd": "@php probe.php",
            "failure": ["@php failure.php", "touch should-not-run"],
            "slow": "sleep 2 && touch finished",
        },
        "scripts-descriptions": {"check": "Check forwarded arguments"},
    }
    (project / "composer.json").write_text(json.dumps(manifest))
    (project / "probe.php").write_text(
        "<?php echo json_encode([getenv('COMPOSER_DEV_MODE'), getenv('SCRIPT_VALUE'),"
        " array_slice($argv, 1)]), PHP_EOL;"
    )
    (project / "failure.php").write_text("<?php exit(7);")
    outputs = []
    for command in (official, native):
        def execute(*args, status=0, extra_env=None):
            result = subprocess.run([*command, args[0], "--no-ansi", "--no-plugins", "--no-interaction", *args[1:]],
                                    cwd=project, env=env | (extra_env or {}), capture_output=True,
                                    text=True, timeout=10)
            assert result.returncode == status, (command, args, result.stdout, result.stderr)
            return result

        listed = execute("run-script", "--list")
        assert "scripts:" in listed.stderr
        rows = [line.rstrip() for line in listed.stdout.splitlines()]
        assert [line.split()[0] for line in rows] == list(manifest["scripts"])
        assert "Check forwarded arguments" in rows[0]
        result = execute("run", "--no-dev", "check", "--", "--flag", "two words", "a'b", "")
        arguments = [json.loads(line) for line in result.stdout.splitlines()]
        assert arguments == [
            ["0", "shared", ["first", "--flag", "two words", "a'b", "", "last"]],
            ["0", "shared", ["fixed"]],
        ]
        outputs.append((listed.stdout, result.stdout))
        result = execute("run-script", "--no-dev", "--dev", "post-install-cmd", "manual")
        assert json.loads(result.stdout) == ["1", False, ["manual"]]
        failure = execute("run-script", "failure", status=7)
        assert "error code 7" in failure.stderr
        assert not (project / "should-not-run").exists()
        assert "is not defined" in execute("run-script", "missing", status=1).stderr
        assert "exceeded the timeout" in execute("run-script", "--timeout=1", "slow", status=1).stderr
        assert not (project / "finished").exists()
        execute("run-script", "--timeout", "0", "probe", extra_env={"COMPOSER_PROCESS_TIMEOUT": "1"})
    assert outputs[0] == outputs[1], outputs
    print("Run-script listing, argument forwarding, dev mode, failure and timeout matched")


def verify_named_scripts(root, official, native, env, flags):
    project = root / "named-scripts"
    project.mkdir()
    manifest = {
        "license": "MIT",
        "scripts": {
            "show-args": "@php probe.php",
            "alias-owner": "@php probe.php latest",
            "failure": "@php failure.php",
            "post-install-cmd": "touch unexpected",
            "install": "touch unexpected",
        },
        "scripts-descriptions": {"show-args": "Show script arguments"},
        "scripts-aliases": {
            "show-args": ["report", "shared"],
            "alias-owner": ["shared"],
            "install": ["hidden-install"],
            "post-install-cmd": ["hidden-event"],
        },
    }
    (project / "composer.json").write_text(json.dumps(manifest))
    (project / "probe.php").write_text(
        "<?php echo json_encode([getenv('COMPOSER_DEV_MODE'), array_slice($argv, 1)]), PHP_EOL;"
    )
    (project / "failure.php").write_text("<?php exit(7);")
    options = [flag for flag in flags if flag != "--no-scripts"]
    for command in (official, native):
        def execute(name, *args, status=0, extra_env=None):
            result = subprocess.run(
                [*command, "--working-dir", str(project), name, *options, *args],
                cwd=root, env=env | (extra_env or {}), capture_output=True, text=True, timeout=10,
            )
            assert result.returncode == status, (name, args, result.stdout, result.stderr)
            return result

        direct = execute("show-args", "--no-dev", "--", "--dev", "two words", "a'b", "")
        alias = execute("report", "--no-dev", "--", "--dev", "two words", "a'b", "")
        assert direct.stdout == alias.stdout
        assert json.loads(direct.stdout) == ["0", ["--dev", "two words", "a'b", ""]]
        assert json.loads(execute("shared", "argument").stdout) == ["1", ["latest", "argument"]]
        assert json.loads(execute("report", "first", "--unknown", "second").stdout) == ["1", ["first"]]
        alternate = project / "custom.json"
        alternate.write_text(json.dumps(manifest))
        assert json.loads(execute("report", "override", extra_env={"COMPOSER": str(alternate)}).stdout) == [
            "1", ["override"],
        ]
        assert execute("report", "--no-scripts").stdout == ""
        assert execute("report", "--quiet").stdout == ""
        assert execute("report", extra_env={"COMPOSER_SKIP_SCRIPTS": "show-args"}).stdout == ""
        assert "Show script arguments" in execute("report", "--help").stdout
        assert "error code 7" in execute("failure", status=7).stderr
        for name in ("post-install-cmd", "hidden-event", "hidden-install"):
            assert "is not defined" in execute(name, status=1).stderr
        assert "is not defined" in execute("run-script", "report", status=1).stderr
        assert not (project / "unexpected").exists()
    print("Named project scripts, aliases, argument handling, reserved names and exit codes matched")


def verify_php_callbacks(root, official, native, env, flags):
    project = root / "php-callbacks"
    project.mkdir()
    manifest = {
        "license": "MIT",
        "autoload": {"psr-4": {"Fixture\\": "src/"}},
        "autoload-dev": {"classmap": ["DevHook.php"]},
        "scripts": {
            "entry": ["@putenv CALLBACK_ENV=from-shell", "@nested first", "Fixture\\Hook::inspect",
                      'printf "%s" "$CALLBACK_ENV" @no_additional_args'],
            "nested": ["Missing::run", "Fixture\\Hook::missing", "Fixture\\Hook::start",
                       "Fixture\\Hook::stop", "touch unexpected"],
            "development": "DevHook::run",
            "exception": ["Fixture\\Hook::fail", "touch unexpected"],
            "pre-install-cmd": "Fixture\\Hook::prepare",
            "post-install-cmd": ["FixtureDependency\\Callback::run", "Fixture\\Hook::finish"],
        },
        "scripts-aliases": {"development": ["development-alias"]},
    }
    (project / "composer.json").write_text(json.dumps(manifest))
    (project / "src").mkdir()
    (project / "src/Hook.php").write_text(r"""<?php
namespace Fixture;
use Composer\Script\Event;
final class Hook
{
    private static int $calls = 0;
    public static function start(Event $event): bool
    {
        $event->getIO()->write(json_encode([
            $event->getName(), $event->getArguments(), $event->isDevMode(),
            $event->getOriginatingEvent()?->getName(), ++self::$calls, getenv('CALLBACK_ENV'),
        ]));
        return false;
    }
    public static function stop(Event $event): void
    {
        $event->getIO()->write('counter=' . ++self::$calls);
        putenv('CALLBACK_ENV=from-php');
        $event->stopPropagation();
    }
    public static function inspect(Event $event): void
    {
        $event->getIO()->write(getenv('CALLBACK_ENV'));
    }
    public static function prepare(Event $event): bool
    {
        if (getenv('EXIT_BEFORE_INSTALL')) {
            exit(0);
        }
        self::$calls++;
        $event->getIO()->write('pre-install');
        return false;
    }
    public static function finish(Event $event): void
    {
        $event->getIO()->write('post-install counter=' . ++self::$calls);
    }
    public static function fail(Event $event): void
    {
        throw new \RuntimeException('fixture callback failed');
    }
}
""")
    (project / "DevHook.php").write_text(r"""<?php
final class DevHook {
    public static function run(Composer\Script\Event $event): void {
        echo 'dev-callback', PHP_EOL;
    }
}
""")
    run_flags = [flag for flag in flags if flag != "--no-scripts"]
    expected = [["nested", ["first", "--dash", "two words"], False, "entry", 1, "from-shell"]]

    for command in (official, native):
        def run(*args, status=0):
            result = subprocess.run(
                [*command, args[0], *run_flags, *args[1:]], cwd=project,
                env=env | {"COLUMNS": "200"}, capture_output=True, text=True, timeout=15,
            )
            assert result.returncode == status, (command, args, result)
            return result

        result = run("run-script", "--no-dev", "entry", "--", "--dash", "two words", status=1)
        lines = result.stdout.splitlines()
        assert lines and [json.loads(lines[0])] == expected and lines[1:] == ["counter=2", "from-php", "from-shell"], result
        assert "Class Missing is not autoloadable" in result.stderr, result
        assert "Method Fixture\\Hook::missing is not callable" in result.stderr, result
        assert run("development-alias").stdout == "dev-callback\n"
        assert "Class DevHook is not autoloadable" in run("development-alias", "--no-dev").stderr
        failure = run("run-script", "exception", status=1)
        assert "terminated with an exception" in failure.stderr and "fixture callback failed" in failure.stderr
        assert not (project / "unexpected").exists()
        assert not (project / "vendor").exists()
    package = {
        "name": "fixture/callback-module",
        "version": "1.0.0",
        "autoload": {"psr-4": {"FixtureDependency\\": "src/"}},
    }
    archive = root / "callback-module.zip"
    package["dist"] = {"type": "zip", "url": archive.as_uri()}
    with zipfile.ZipFile(archive, "w") as stream:
        stream.writestr("payload/src/Callback.php", r"""<?php
namespace FixtureDependency;
class Callback {
    static function run(\Composer\Script\Event $event): void {
        $event->getIO()->write($event->getName() . ' dependency-callback');
    }
}
""")
    manifest.update(
        require={"fixture/callback-module": "^1"},
        repositories=[{"packagist.org": False}, {"type": "package", "package": package}],
    )
    (project / "composer.json").write_text(json.dumps(manifest))
    subprocess.run([*official, "update", "--no-install", "--no-audit", *flags], cwd=project,
                   env=env, check=True, capture_output=True, timeout=15)
    lock = (project / "composer.lock").read_bytes()
    for label, command in (("official", official), ("native", native)):
        installation = root / f"callback-install-{label}"
        shutil.copytree(project, installation)
        result = subprocess.run(
            [*command, "install", *run_flags], cwd=installation,
            env=env | {"EXIT_BEFORE_INSTALL": "1"}, capture_output=True, text=True, timeout=15,
        )
        assert (result.returncode, result.stdout) == (0, ""), result
        assert not (installation / "vendor/fixture/callback-module").exists()
        result = subprocess.run(
            [*command, "install", *run_flags], cwd=installation,
            env=env, capture_output=True, text=True, timeout=15,
        )
        assert result.returncode == 0, result
        assert result.stdout.splitlines() == [
            "pre-install", "post-install-cmd dependency-callback", "post-install counter=2",
        ], result
        assert (installation / "composer.lock").read_bytes() == lock
    print("PHP callback event data, state, propagation, install lifecycle and exit behavior matched")


def verify_php_callback_services(root, official, native, env, flags):
    project = root / "callback-services"
    project.mkdir()
    home = root / "callback-services-home"
    home.mkdir()
    (home / "config.json").write_text(json.dumps({"config": {"process-timeout": 87}}))
    manifest = {
        "name": "fixture/callback-services",
        "version": "1.4.0",
        "description": "Callback Composer API fixture",
        "license": "MIT",
        "minimum-stability": "stable",
        "prefer-stable": True,
        "autoload": {"classmap": ["ServiceProbe.php"]},
        "scripts": {
            "probe": ["ServiceProbe::inspect", "ServiceProbe::checkIdentity"],
            "pre-update-cmd": "ServiceProbe::beforeUpdate",
            "post-update-cmd": "ServiceProbe::afterUpdate",
        },
        "extra": {"ordered": {"first": 1, "second": 2}},
        "config": {"vendor-dir": "vendor-local", "bin-dir": "{$vendor-dir}/tools"},
        "require": {"fixture/application": "^1", "php": "^8"},
        "require-dev": {"fixture/development": "1.0.0"},
        "repositories": [
            {"packagist.org": False},
            {"type": "package", "package": [
                {"name": f"fixture/{part}", "type": "metapackage", "version": "1.0.0"}
                for part in ("application", "development")
            ]},
        ],
    }
    path = project / "project.json"
    path.write_text(json.dumps(manifest))
    (project / "ServiceProbe.php").write_text(r"""<?php
use Composer\Composer;
use Composer\Config;
use Composer\Package\RootPackageInterface;
use Composer\Script\Event;
class ServiceProbe
{
    private static Composer $composer;
    private static \Composer\Package\Locker $locker;

    public static function beforeUpdate(Event $event): void
    {
        self::$locker = $event->getComposer()->getLocker();
        echo self::$locker->isLocked() ? "locked-before\n" : "unlocked-before\n";
    }

    public static function afterUpdate(Event $event): void
    {
        $locker = $event->getComposer()->getLocker();
        echo ($locker === self::$locker && self::$locker->isLocked()) ? "locked-after\n" : "missing-after\n";
    }

    public static function inspect(Event $event): void
    {
        $composer = self::$composer = $event->getComposer();
        $package = $composer->getPackage();
        $config = $composer->getConfig();
        $locker = $composer->getLocker();
        $link = $package->getRequires()['fixture/application'];
        $result = [
            'type' => $package instanceof RootPackageInterface,
            'name' => $package->getName(),
            'versions' => [$package->getVersion(), $package->getPrettyVersion()],
            'extra' => $package->getExtra(),
            'description' => $package->getDescription(),
            'root-license' => $package->getLicense(),
            'root-config' => $package->getConfig(),
            'links' => [$link->getSource(), $link->getTarget(), $link->getPrettyConstraint()],
            'config' => [
                $config->get('vendor-dir'), $config->get('vendor-dir', Config::RELATIVE_PATHS),
                $config->get('bin-dir', Config::RELATIVE_PATHS), $config->get('process-timeout'),
                $config->has('vendor-dir'), $config->has('unknown'),
                $config->raw()['config']['vendor-dir'], $config->all(Config::RELATIVE_PATHS)['config']['bin-dir'],
            ],
            'locked' => $locker->isLocked(),
        ];
        if ($result['locked']) {
            $result['fresh'] = $locker->isFresh();
            $repository = $locker->getLockedRepository(true);
            $result['packages'] = array_map(static fn ($p) => [
                $p->getName(), $p->getVersion(), $p->getType(),
            ], $repository->getPackages());
            $result['package-count'] = count($repository);
            $result['dev'] = $locker->getDevPackageNames();
            $result['platform'] = $locker->getPlatformRequirements()['php']->getPrettyConstraint();
            $result['locked-composer'] = $locker->getPluginApi();
            $result['hash'] = $locker->getLockData()['content-hash'];
        }
        echo json_encode($result, JSON_THROW_ON_ERROR), PHP_EOL;
    }

    public static function checkIdentity(Event $event): void
    {
        echo $event->getComposer() === self::$composer ? "same\n" : "different\n";
    }
}
""")
    settings = dict(env, COMPOSER=str(path), COMPOSER_HOME=str(home), COMPOSER_VENDOR_DIR="injected-vendor")
    agent_flags = [flag for flag in flags if flag != "--no-scripts"]

    def compare():
        outputs = []
        for command in (official, native):
            result = subprocess.run([*command, "run-script", "probe", *agent_flags], cwd=project,
                                    env=settings, capture_output=True, text=True, timeout=15)
            assert result.returncode == 0, (command, result)
            lines = result.stdout.splitlines()
            assert len(lines) == 2 and lines[1] == "same", result
            outputs.append(json.loads(lines[0]))
        assert outputs[0] == outputs[1], outputs
        return outputs[0]

    unsealed = compare()
    assert not unsealed["locked"], unsealed
    assert unsealed["config"][:4] == [
        str(project / "injected-vendor"), "injected-vendor", "injected-vendor/tools", 87,
    ], unsealed
    subprocess.run([*official, "update", "--no-install", "--no-audit", *flags],
                   cwd=project, env=settings, check=True, capture_output=True, timeout=15)
    locked = compare()
    assert locked["locked"] and locked["fresh"] and locked["dev"] == ["fixture/development"], locked
    assert locked["packages"] == [
        ["fixture/application", "1.0.0.0", "metapackage"],
        ["fixture/development", "1.0.0.0", "metapackage"],
    ], locked
    manifest["extra"]["changed"] = True
    path.write_text(json.dumps(manifest))
    assert compare()["fresh"] is False
    assert not (project / "injected-vendor").exists()
    for label, command in (("official", official), ("native", native)):
        update_project = root / f"callback-services-update-{label}"
        update_project.mkdir()
        update_manifest = update_project / "project.json"
        update_manifest.write_bytes(path.read_bytes())
        shutil.copyfile(project / "ServiceProbe.php", update_project / "ServiceProbe.php")
        result = subprocess.run(
            [*command, "update", "--no-audit", *agent_flags], cwd=update_project,
            env=settings | {"COMPOSER": str(update_manifest)}, capture_output=True, text=True, timeout=15,
        )
        assert (result.returncode, result.stdout.splitlines()) == (0, ["unlocked-before", "locked-after"]), result
    print("Callback Composer services, effective config, alternate lock and package queries matched")


def verify_plugin_permissions(root, official, native, env, flags):
    name = "fixture/sample-plugin"
    archive = root / "sample-plugin.zip"
    package = {
        "name": name,
        "version": "1.0.0",
        "type": "composer-plugin",
        "require": {"composer-plugin-api": "^2.0"},
        "autoload": {"psr-4": {"FixturePlugin\\": "src/"}},
        "extra": {"class": "FixturePlugin\\Plugin"},
        "dist": {"type": "zip", "url": archive.as_uri()},
    }
    with zipfile.ZipFile(archive, "w") as stream:
        stream.writestr("payload/composer.json", json.dumps(package))
        stream.writestr("payload/src/Plugin.php", '''<?php
namespace FixturePlugin;
use Composer\\Composer;
use Composer\\IO\\IOInterface;
use Composer\\Plugin\\PluginInterface;
final class Plugin implements PluginInterface {
    public function activate(Composer $composer, IOInterface $io): void { touch('plugin-activated'); }
    public function deactivate(Composer $composer, IOInterface $io): void {}
    public function uninstall(Composer $composer, IOInterface $io): void {}
}
''')
    base = {
        "license": "MIT",
        "require": {name: "^1"},
        "repositories": [{"packagist.org": False}, {"type": "package", "package": package}],
    }
    options = [flag for flag in flags if flag != "--no-plugins"]
    seed = root / "plugin-lock"
    seed.mkdir()
    (seed / "composer.json").write_text(json.dumps(base))
    subprocess.run([*official, "update", "--no-install", "--no-audit", *flags], cwd=seed,
                   env=env, check=True, capture_output=True, timeout=15)
    locked = json.loads((seed / "composer.lock").read_bytes())

    for case in ("disabled", "ordered", "inherited", "local-first", "optional", "unknown", "legacy", "enabled", "early-download"):
        for label, command in (("official", official), ("native", native)):
            project = root / f"plugin-{case}-{label}"
            project.mkdir()
            home = project / "home"
            home.mkdir()
            data = dict(base)
            lock = json.loads(json.dumps(locked))
            if case == "disabled":
                data["config"] = {"allow-plugins": False}
            elif case == "ordered":
                data["config"] = {"allow-plugins": {"FIXTURE/*": False, name: True}}
            elif case == "inherited":
                (home / "config.json").write_text(json.dumps({"config": {"allow-plugins": {"*": False}}}))
            elif case == "local-first":
                data["config"] = {"allow-plugins": {name: False}}
                (home / "config.json").write_text(json.dumps({"config": {"allow-plugins": {"*": True}}}))
            elif case == "optional":
                lock["packages"][0]["extra"]["plugin-optional"] = True
            elif case == "legacy":
                lock.pop("plugin-api-version")
            elif case in ("enabled", "early-download"):
                data["config"] = {"allow-plugins": {name: True}}
                if case == "early-download":
                    lock["packages"][0]["extra"]["plugin-modifies-downloads"] = True
            (project / "composer.json").write_text(json.dumps(data))
            lock_path = project / "composer.lock"
            lock_path.write_text(json.dumps(lock))
            before = lock_path.read_bytes()

            def run(subcommand, *args, status=0):
                result = subprocess.run(
                    [*command, subcommand, *options, *args], cwd=project,
                    env=dict(env, COMPOSER_HOME=str(home), COMPOSER_CACHE_DIR=str(project / "cache"), COLUMNS="200"),
                    capture_output=True, text=True, timeout=15,
                )
                assert result.returncode == status, (case, label, subcommand, args, result)
                assert lock_path.read_bytes() == before
                return result.stdout + result.stderr

            inventory = project / "vendor/composer/installed.json"
            marker = project / "plugin-activated"
            if case == "unknown":
                run("install", "--dry-run")
                run("install", "--download-only")
                assert not inventory.exists() and not marker.exists()
                assert "blocked by your allow-plugins config" in run("install", status=1)
            elif case == "legacy":
                assert "generated before the allow-plugins security feature" in run("install", status=1)
            elif case == "early-download" and label == "native":
                assert "plugin-modifies-downloads is not supported" in run("install", status=1)
                assert not inventory.exists() and not marker.exists()
            else:
                run("install")
                assert inventory.is_file()
                run("dump-autoload")
                assert (project / "vendor/fixture/sample-plugin/src/Plugin.php").is_file()
                assert marker.exists() == (case in ("enabled", "early-download"))
                if case == "disabled":
                    data["config"] = {"allow-plugins": True}
                    (project / "composer.json").write_text(json.dumps(data))
                    run("install")
                    assert marker.exists()
    print("Plugin permissions, inactive installs and autoload, and dry-run/download-only matched")


def verify_plugin_lifecycle(root, official, native, env, flags):
    name = "fixture/lifecycle"
    packages = []
    for version in ("1.0.0", "2.0.0"):
        archive = root / f"lifecycle-{version}.zip"
        with zipfile.ZipFile(archive, "w") as stream:
            script = r"""<?php
namespace FixtureLifecycle;
use Composer\Composer;
use Composer\IO\IOInterface;
use Composer\Plugin\PluginInterface;
final class Plugin implements PluginInterface
{
    private static int $activations = 0;

    public static function record(\Composer\Script\Event $event): void
    {
        file_put_contents('lifecycle.log', $event->getName() . ':' . self::$activations . "\n", FILE_APPEND);
    }

    public function activate(Composer $composer, IOInterface $io): void
    {
        if (getenv('FAIL_ACTIVATION') === 'VERSION') {
            throw new \RuntimeException('fixture activation failed');
        }
        self::$activations++;
        file_put_contents('lifecycle.log', "activate:VERSION\n", FILE_APPEND);
    }
    public function deactivate(Composer $composer, IOInterface $io): void
    {
        file_put_contents('lifecycle.log', "deactivate:VERSION\n", FILE_APPEND);
    }
    public function uninstall(Composer $composer, IOInterface $io): void
    {
        file_put_contents('lifecycle.log', "uninstall:VERSION\n", FILE_APPEND);
    }
}
"""
            stream.writestr("payload/src/Plugin.php", script.replace("VERSION", version))
        packages.append({
            "name": name, "version": version, "type": "composer-plugin",
            "require": {"composer-plugin-api": "^2.0"},
            "autoload": {"psr-4": {"FixtureLifecycle\\": "src/"}},
            "extra": {"class": "FixtureLifecycle\\Plugin"},
            "dist": {"type": "zip", "url": archive.as_uri()},
        })
    options = [flag for flag in flags if flag != "--no-plugins"]
    for label, command in (("official", official), ("native", native)):
        project = root / f"lifecycle-{label}"
        project.mkdir()
        manifest = {
            "license": "MIT",
            "require": {name: "1.0.0"},
            "config": {"allow-plugins": {name: True}},
            "scripts": {
                "post-install-cmd": ["FixtureLifecycle\\Plugin::record", "@composer run-script nested"],
                "nested": "FixtureLifecycle\\Plugin::record",
            },
            "repositories": [{"packagist.org": False}, {"type": "package", "package": packages}],
        }
        path = project / "composer.json"
        path.write_text(json.dumps(manifest))
        logfile = project / "lifecycle.log"
        settings = dict(env, COMPOSER_HOME=str(project / "home"), COLUMNS="200")

        def run(args, expected, status=0, extra_env=None, scripts=False):
            logfile.unlink(missing_ok=True)
            command_flags = [flag for flag in options if not scripts or flag != "--no-scripts"]
            result = subprocess.run([*command, *args, *command_flags], cwd=project,
                                    env=settings | (extra_env or {}), capture_output=True, text=True, timeout=15)
            assert result.returncode == status, (label, args, result)
            lines = logfile.read_text().splitlines() if logfile.exists() else []
            assert lines == expected, (label, args, lines, result)
            return result

        run(["update", "--no-install", "--no-audit"], [])
        lock = project / "composer.lock"
        before = lock.read_bytes()
        error = run(["install"], [], status=1, extra_env={"FAIL_ACTIVATION": "1.0.0"})
        assert "fixture activation failed" in error.stderr, error
        assert lock.read_bytes() == before and not (project / "vendor" / name).exists()
        run(["install"], ["activate:1.0.0"])
        run(["install"], ["activate:1.0.0", "post-install-cmd:1", "activate:1.0.0", "nested:1"], scripts=True)
        run(["dump-autoload"], ["activate:1.0.0"])
        run(["reinstall", name], ["activate:1.0.0", "deactivate:1.0.0", "uninstall:1.0.0", "activate:1.0.0"])
        manifest["require"][name] = "2.0.0"
        path.write_text(json.dumps(manifest))
        if label == "native":
            vendor = project / "vendor"
            snapshot = vendor_snapshot(vendor, True)
            failed = run(["update", "--no-audit"], ["activate:1.0.0", "deactivate:1.0.0"],
                         status=1, extra_env={"FAIL_ACTIVATION": "2.0.0"})
            assert "fixture activation failed" in failed.stderr
            assert vendor_snapshot(vendor, True) == snapshot
        run(["update", "--no-audit"], ["activate:1.0.0", "deactivate:1.0.0", "activate:2.0.0"])
        run(["remove", name, "--no-audit"], [
            "activate:2.0.0", "deactivate:2.0.0", "activate:2.0.0", "deactivate:2.0.0", "uninstall:2.0.0",
        ])
        assert not (project / "vendor" / name).exists()
    print("Authorized plugin activation, replacement, removal and failed activation matched")


def verify_plugin_subscribers(root, official, native, env, flags):
    name = "fixture/subscriber"
    archive = root / "subscriber.zip"
    with zipfile.ZipFile(archive, "w") as stream:
        stream.writestr("payload/src/Plugin.php", r"""<?php
namespace FixtureSubscriber;
use Composer\Composer;
use Composer\EventDispatcher\EventSubscriberInterface;
use Composer\IO\IOInterface;
use Composer\Plugin\PluginInterface;
use Composer\Script\Event;
use Composer\Script\ScriptEvents;

final class Plugin implements PluginInterface, EventSubscriberInterface
{
    private Composer $composer;
    private static ?Event $installEvent = null;

    public function activate(Composer $composer, IOInterface $io): void
    {
        $this->composer = $composer;
        $composer->getEventDispatcher()->addListener('post-install-cmd', [$this, 'manual']);
    }

    public function deactivate(Composer $composer, IOInterface $io): void {}
    public function uninstall(Composer $composer, IOInterface $io): void {}

    public static function getSubscribedEvents(): array
    {
        return [
            ScriptEvents::PRE_AUTOLOAD_DUMP => 'prepare',
            ScriptEvents::POST_INSTALL_CMD => [['first', 10], ['samePriority'], ['last', -5]],
            'post-update-cmd' => 'unexpected',
            'listener-only' => [['fail'], ['continued', -10]],
            'stopped' => ['stop', 10],
            'child' => 'child',
        ];
    }

    public function prepare(Event $event): void
    {
        self::note($event->getFlags()['optimize'] ? 'pre-autoload optimized' : 'pre-autoload regular');
        file_put_contents('generated/Generated.php', '<?php class Generated {}');
    }

    public function first(Event $event): void
    {
        self::$installEvent = $event;
        self::note('first');
        $this->composer->getEventDispatcher()->removeListener([$this, 'last']);
    }

    public function manual(Event $event): void { self::note('manual'); }
    public function samePriority(Event $event): void { self::note('same priority'); }
    public function last(Event $event): void { self::note('last'); }
    public function unexpected(Event $event): void { self::note('removed plugin still listening'); }

    public static function rootScript(Event $event): void
    {
        self::note($event === self::$installEvent ? 'root same event' : 'root different event');
    }

    public function fail(Event $event): bool
    {
        self::note(json_encode($event->getArguments()));
        return false;
    }

    public function continued(Event $event): void { self::note('continued'); }

    public function stop(Event $event): void
    {
        self::note('stop');
        $event->stopPropagation();
    }

    public function child(Event $event): void
    {
        self::note($event->getOriginatingEvent()->getName());
    }

    private static function note(string $message): void
    {
        file_put_contents('subscriber.log', $message . "\n", FILE_APPEND);
    }
}
""")
    manifest = {
        "license": "MIT",
        "require": {name: "1.0.0"},
        "config": {"allow-plugins": {name: True}},
        "autoload": {"classmap": ["generated/"]},
        "scripts": {
            "post-install-cmd": "FixtureSubscriber\\Plugin::rootScript",
            "stopped": "touch unexpected",
            "parent": "@child",
        },
        "repositories": [
            {"packagist.org": False},
            {"type": "package", "package": {
                "name": name, "version": "1.0.0", "type": "composer-plugin",
                "require": {"composer-plugin-api": "^2.0"},
                "autoload": {"psr-4": {"FixtureSubscriber\\": "src/"}},
                "extra": {"class": "FixtureSubscriber\\Plugin"},
                "dist": {"type": "zip", "url": archive.as_uri()},
            }},
        ],
    }
    options = [flag for flag in flags if flag not in ("--no-plugins", "--no-scripts")]
    for label, command in (("official", official), ("native", native)):
        project = root / f"subscriber-{label}"
        project.mkdir()
        generated = project / "generated"
        generated.mkdir()
        (project / "composer.json").write_text(json.dumps(manifest))
        log = project / "subscriber.log"
        settings = dict(env, COMPOSER_HOME=str(project / "home"))

        def run(args, expected, status=0, extra_env=None):
            log.unlink(missing_ok=True)
            result = subprocess.run([*command, args[0], *options, *args[1:]], cwd=project,
                                    env=settings | (extra_env or {}), capture_output=True, text=True, timeout=15)
            assert result.returncode == status, (label, args, result)
            observed = log.read_text().splitlines() if log.exists() else []
            assert observed == expected, (label, args, observed, result)

        run(["update", "--no-install", "--no-audit"], [])
        run(["install", "-o"], [
            "pre-autoload optimized", "first", "manual", "same priority", "root same event", "last",
        ])
        assert "Generated.php" in (project / "vendor/composer/autoload_classmap.php").read_text()
        run(["install"], ["pre-autoload regular", "first", "manual", "same priority", "last"],
            extra_env={"COMPOSER_SKIP_SCRIPTS": "post-install-cmd"})
        run(["install", "--no-scripts"], ["pre-autoload regular", "first", "manual", "same priority", "last"])
        run(["dump-autoload", "--no-scripts"], ["pre-autoload regular"])
        run(["run-script", "listener-only", "--", "two words"], ['["two words"]', "continued"], status=1)
        run(["run-script", "stopped"], ["stop"])
        assert not (project / "unexpected").exists()
        run(["run-script", "parent"], ["parent"])
        run(["remove", name, "--no-audit"], [])
    print("Plugin subscribers, root hook priority, propagation, flags and removal matched")


def verify_plugin_package_events(root, official, native, env, flags):
    archive = root / "package-observer.zip"
    with zipfile.ZipFile(archive, "w") as stream:
        stream.writestr("payload/src/Plugin.php", r"""<?php
namespace PackageObserver;
use Composer\Composer;
use Composer\EventDispatcher\EventSubscriberInterface;
use Composer\Installer\PackageEvent;
use Composer\Installer\PackageEvents;
use Composer\IO\IOInterface;
use Composer\Plugin\PluginInterface;

final class Plugin implements PluginInterface, EventSubscriberInterface
{
    public function activate(Composer $composer, IOInterface $io): void {}
    public function deactivate(Composer $composer, IOInterface $io): void {}
    public function uninstall(Composer $composer, IOInterface $io): void {}

    public static function getSubscribedEvents(): array
    {
        return [
            PackageEvents::PRE_PACKAGE_INSTALL => 'observe',
            PackageEvents::POST_PACKAGE_INSTALL => [['observe', 10], ['after', -10]],
            PackageEvents::PRE_PACKAGE_UPDATE => 'observe',
            PackageEvents::POST_PACKAGE_UPDATE => 'observe',
            PackageEvents::PRE_PACKAGE_UNINSTALL => 'observe',
            PackageEvents::POST_PACKAGE_UNINSTALL => 'observe',
        ];
    }

    public function after(PackageEvent $event): void
    {
        if (getenv('ROOT_PACKAGE_HOOKS')) {
            file_put_contents('hooks.log', "plugin-after\n", FILE_APPEND);
        }
    }

    public function observe(PackageEvent $event): void
    {
        if (getenv('ROOT_PACKAGE_HOOKS') && $event->getName() === PackageEvents::POST_PACKAGE_INSTALL) {
            $GLOBALS['fixture_package_event'] = $event;
            file_put_contents('hooks.log', "plugin-before\n", FILE_APPEND);
        }
        $op = $event->getOperation();
        $type = $op->getOperationType();
        $package = $type === 'update' ? $op->getTargetPackage() : $op->getPackage();
        $local = [];
        foreach ($event->getLocalRepo()->getPackages() as $installed) {
            $local[$installed->getName()] = $installed->getPrettyVersion();
        }
        ksort($local);
        $data = [
            'event' => $event->getName(),
            'type' => $type,
            'name' => $package->getName(),
            'initial' => $type === 'update' ? $op->getInitialPackage()->getPrettyVersion() : null,
            'version' => $package->getPrettyVersion(),
            'local' => $local,
            'operations' => array_map(static fn ($op) => $op->getOperationType(), $event->getOperations()),
            'same-operation' => in_array($op, $event->getOperations(), true),
            'dev' => $event->isDevMode(),
        ];
        file_put_contents('package-events.log', json_encode($data) . "\n", FILE_APPEND);
        if (getenv('REJECT_EVENT') === $event->getName()) {
            throw new \RuntimeException('fixture package event failed');
        }
    }
}
""")
    name = "fixture/observer"
    package = {
        "name": name, "version": "1.0.0", "type": "composer-plugin",
        "require": {"composer-plugin-api": "^2.0"},
        "dist": {"type": "zip", "url": archive.as_uri()},
        "autoload": {"psr-4": {"PackageObserver\\": "src/"}},
        "extra": {"class": "PackageObserver\\Plugin"},
    }
    packages = [
        package,
        {"name": "fixture/alpha", "version": "1.0.0", "type": "metapackage"},
        {"name": "fixture/alpha", "version": "2.0.0", "type": "metapackage"},
        {"name": "fixture/zeta", "version": "1.0.0", "type": "metapackage"},
    ]
    options = [flag for flag in flags if flag != "--no-plugins"]
    results = []
    for label, command in (("official", official), ("native", native)):
        project = root / f"package-event-{label}"
        project.mkdir()
        manifest = {
            "license": "MIT",
            "require": {name: "1.0.0", "fixture/alpha": "1.0.0", "fixture/zeta": "1.0.0"},
            "config": {"allow-plugins": {name: True}},
            "autoload": {"classmap": ["RootPackageHook.php"]},
            "scripts": {
                "post-package-install": [
                    "RootPackageHook::record", "@nested from-package",
                    "printf 'shell\\n' >> hooks.log",
                ],
                "nested": "RootPackageHook::nested",
            },
            "repositories": [{"packagist.org": False}, {"type": "package", "package": packages}],
        }
        path = project / "composer.json"
        path.write_text(json.dumps(manifest))
        (project / "RootPackageHook.php").write_text(r"""<?php
use Composer\Installer\PackageEvent;
use Composer\Script\Event;

class RootPackageHook
{
    public static function record(PackageEvent $event): void
    {
        $shared = $event === ($GLOBALS['fixture_package_event'] ?? null) ? 'shared' : 'standalone';
        file_put_contents('hooks.log', $shared . ':' . $event->getOperation()->getPackage()->getName() . "\n", FILE_APPEND);
        if (getenv('STOP_PACKAGE_ROOT')) {
            $event->stopPropagation();
        }
    }

    public static function nested(Event $event): void
    {
        $origin = $event->getOriginatingEvent();
        $text = $origin instanceof PackageEvent ? $origin->getName() : 'invalid-origin';
        file_put_contents('hooks.log', $text . ':' . implode(' ', $event->getArguments()) . "\n", FILE_APPEND);
    }
}
""")
        log = project / "package-events.log"
        settings = dict(env, COMPOSER_HOME=str(project / "home"))

        def run(*args, status=0, extra_env=None, scripts=False):
            log.unlink(missing_ok=True)
            command_flags = [flag for flag in options if not scripts or flag != "--no-scripts"]
            result = subprocess.run([*command, args[0], *command_flags, *args[1:]], cwd=project,
                                    env=settings | (extra_env or {}), capture_output=True, text=True, timeout=15)
            assert result.returncode == status, (label, args, result)
            records = [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []
            assert all(entry["same-operation"] for entry in records)
            return records, result

        assert run("update", "--no-install", "--no-audit")[0] == []
        initial, _ = run("install")
        assert run("install")[0] == []
        manifest["require"]["fixture/alpha"] = "2.0.0"
        path.write_text(json.dumps(manifest))
        assert run("update", "--no-install", "--no-audit")[0] == []
        assert run("install", "--dry-run")[0] == []
        assert run("install", "--download-only")[0] == []
        assert run("install", "--no-plugins", "--dry-run")[0] == []
        if label == "native":
            snapshot = vendor_snapshot(project / "vendor", True)
            _, failure = run("install", status=1, extra_env={"REJECT_EVENT": "post-package-update"})
            assert "fixture package event failed" in failure.stderr, failure
            assert vendor_snapshot(project / "vendor", True) == snapshot
        updated, _ = run("install", "--no-dev")
        reinstalled, _ = run("reinstall", "fixture/alpha")
        removed, _ = run("remove", "fixture/zeta", "--no-audit")
        results.append((initial, updated, removed, reinstalled))
        hooks = project / "hooks.log"
        run("reinstall", "fixture/alpha", scripts=True, extra_env={"ROOT_PACKAGE_HOOKS": "1"})
        assert hooks.read_text().splitlines() == [
            "plugin-before", "shared:fixture/alpha", "post-package-install:from-package", "shell", "plugin-after",
        ]
        hooks.unlink()
        run("reinstall", "fixture/alpha", "--no-plugins", scripts=True)
        assert hooks.read_text().splitlines() == [
            "standalone:fixture/alpha", "post-package-install:from-package", "shell",
        ]
        hooks.unlink()
        run("reinstall", "fixture/alpha", scripts=True,
            extra_env={"ROOT_PACKAGE_HOOKS": "1", "STOP_PACKAGE_ROOT": "1"})
        assert hooks.read_text().splitlines() == ["plugin-before", "shared:fixture/alpha"]

        manifest["scripts"]["post-package-install"] = ["exit 17"]
        path.write_text(json.dumps(manifest))
        snapshot = vendor_snapshot(project / "vendor", True)
        _, failure = run("reinstall", "fixture/alpha", scripts=True, status=17)
        assert "returned with error code 17" in failure.stderr, failure
        if label == "native":
            assert vendor_snapshot(project / "vendor", True) == snapshot
    assert results[0] == results[1], results
    assert [entry["event"] for entry in results[0][1]] == ["pre-package-update", "post-package-update"]
    assert [entry["event"] for entry in results[0][2]] == ["pre-package-uninstall", "post-package-uninstall"]
    assert any(entry["event"] == "post-package-install" and entry["name"] == name for entry in results[0][0])
    assert [event["operations"] for event in results[0][3]] == [
        ["uninstall"], ["uninstall"], ["install"], ["install"],
    ]
    assert not any(event["dev"] for event in results[0][1])
    print("Package event batches, root scripts, plugin priorities, repository state and rollback matched")


def verify_target_directories(root, official, native, env, flags):
    name = "fixture/legacy"
    packages = []
    for version, target, namespace_dir in (
        ("1.0.0", "Legacy/Lib", ""),
        ("2.0.0", "Legacy", "Lib/"),
    ):
        archive = root / f"legacy-{version}.zip"
        with zipfile.ZipFile(archive, "w") as stream:
            stream.writestr(f"payload/{namespace_dir}Widget.php",
                            f"<?php class Legacy_Lib_Widget {{ const VERSION = '{version}'; }}")
            stream.writestr("payload/Mapped.php", "<?php class LegacyMapped {}")
            stream.writestr("payload/bootstrap.php", "<?php function legacy_bootstrap() { return 'loaded'; }")
            stream.writestr("payload/bin/widget", "#!/usr/bin/env php\n<?php echo 'legacy-bin';")
        packages.append({
            "name": name, "version": version, "type": "library", "target-dir": target,
            "dist": {"type": "zip", "url": archive.as_uri()},
            "autoload": {"psr-0": {"Legacy_": ""}, "classmap": ["Mapped.php"], "files": ["bootstrap.php"]},
            "include-path": [""], "bin": ["bin/widget"],
        })
    manifest = {
        "license": "MIT", "require": {name: "1.0.0"},
        "config": {"bin-compat": "proxy"},
        "repositories": [{"packagist.org": False}, {"type": "package", "package": packages}],
    }
    seed = root / "legacy-target-lock"
    seed.mkdir()
    (seed / "composer.json").write_text(json.dumps(manifest))
    subprocess.run([*official, "update", "--no-audit", "--no-install", *flags], cwd=seed,
                   env=env, check=True, capture_output=True, timeout=15)
    original_lock = (seed / "composer.lock").read_bytes()
    snapshots = []
    for label, command in (("official", official), ("native", native)):
        project = root / f"legacy-target-{label}"
        project.mkdir()
        manifest_path = project / "composer.json"
        manifest_path.write_text(json.dumps(manifest))
        vendor = project / "vendor"
        lock = project / "composer.lock"
        lock.write_bytes(original_lock)
        settings = dict(env, COMPOSER_HOME=str(project / "home"), COMPOSER_CACHE_DIR=str(project / "cache"))
        implementation = []
        php = official[0]

        def run(*args, status=0):
            result = subprocess.run([*command, args[0], *flags, *args[1:]], cwd=project,
                                    env=settings, capture_output=True, text=True, timeout=15)
            assert result.returncode == status, (label, args, result)
            return result

        def check(version, target):
            binary = subprocess.run([php, str(vendor / "bin/widget")], cwd=project, env=settings,
                                    capture_output=True, text=True, timeout=15)
            assert (binary.returncode, binary.stdout) == (0, "legacy-bin"), binary
            script = ('require "vendor/autoload.php"; echo Legacy_Lib_Widget::VERSION, "|"'
                      ', legacy_bootstrap(), "|", (int) class_exists("LegacyMapped");')
            result = subprocess.run([php, "-n", "-r", script], cwd=project,
                                    capture_output=True, text=True, timeout=15)
            assert (result.returncode, result.stdout) == (0, f"{version}|loaded|1"), result
            entry = json.loads((vendor / "composer/installed.json").read_text())["packages"][0]
            assert entry["install-path"] == f"../fixture/legacy/{target}", entry
            assert (vendor / "fixture/legacy" / target / "bootstrap.php").is_file()
            implementation.append((json.loads(lock.read_bytes()), vendor_snapshot(vendor, True)))

        run("install", "-o")
        check("1.0.0", "Legacy/Lib")
        run("install", "-o")
        check("1.0.0", "Legacy/Lib")
        shutil.rmtree(vendor)
        archive = root / "legacy-1.0.0.zip"
        unavailable = archive.with_suffix(".offline")
        archive.rename(unavailable)
        try:
            run("install", "-o")
        finally:
            unavailable.rename(archive)
        check("1.0.0", "Legacy/Lib")
        run("reinstall", name, "-o")
        check("1.0.0", "Legacy/Lib")
        run("status")
        assert lock.read_bytes() == original_lock
        updated = dict(manifest, require={name: "2.0.0"})
        manifest_path.write_text(json.dumps(updated))
        run("update", "--no-audit", "-o")
        check("2.0.0", "Legacy")
        assert not (vendor / "fixture/legacy/Legacy/Lib/bootstrap.php").exists()
        run("remove", name, "--no-audit", "-o")
        assert not (vendor / "fixture/legacy").exists() and not (vendor / "bin/widget").exists()
        snapshots.append(implementation)
    for (official_lock, official_tree), (native_lock, native_tree) in zip(*snapshots):
        assert official_lock == native_lock
        assert official_tree == native_tree, sorted(
            key for key in official_tree.keys() | native_tree.keys()
            if official_tree.get(key) != native_tree.get(key)
        )

    source = root / "legacy-path-source"
    source.mkdir()
    path_package = {
        "name": "fixture/legacy-path", "version": "1.0.0",
        "target-dir": "Legacy/Lib", "autoload": {"psr-0": {"Legacy_": ""}},
    }
    (source / "composer.json").write_text(json.dumps(path_package))
    (source / "Widget.php").write_text("<?php class Legacy_Lib_Widget {}")
    for label, command in (("official", official), ("native", native)):
        project = root / f"legacy-path-{label}"
        project.mkdir()
        (project / "composer.json").write_text(json.dumps({
            "license": "MIT",
            "require": {"fixture/legacy-path": "1.0.0"},
            "repositories": [{"packagist.org": False}, {
                "type": "path", "url": "../legacy-path-source", "options": {"symlink": True},
            }],
        }))
        settings = dict(env, COMPOSER_HOME=str(project / "home"))
        result = subprocess.run([*command, "update", "--no-audit", *flags], cwd=project,
                                env=settings, capture_output=True, text=True, timeout=15)
        assert result.returncode == 0, result
        link = project / "vendor/fixture/legacy-path/Legacy/Lib"
        assert link.is_symlink() and link.resolve() == source
        result = subprocess.run([official[0], "-n", "-r",
                                 'require "vendor/autoload.php"; echo (int) class_exists("Legacy_Lib_Widget");'],
                                cwd=project, capture_output=True, text=True, timeout=15)
        assert (result.returncode, result.stdout) == (0, "1"), result
    subprocess.run(["git", "init", "-q", str(source)], check=True, capture_output=True, timeout=15)
    subprocess.run(["git", "-C", str(source), "add", "."], check=True, capture_output=True, timeout=15)
    subprocess.run(["git", "-C", str(source), "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                    "-c", "commit.gpgsign=false", "commit", "-qm", "fixture"], check=True, capture_output=True, timeout=15)
    revision = subprocess.check_output(["git", "-C", str(source), "rev-parse", "HEAD"], text=True, timeout=15).strip()
    source_package = dict(path_package, source={"type": "git", "url": str(source), "reference": revision})
    for label, command in (("official", official), ("native", native)):
        project = root / f"legacy-git-{label}"
        project.mkdir()
        (project / "composer.json").write_text(json.dumps({
            "license": "MIT", "require": {"fixture/legacy-path": "1.0.0"},
            "repositories": [{"packagist.org": False}, {"type": "package", "package": source_package}],
        }))
        settings = dict(env, COMPOSER_HOME=str(project / "home"), COMPOSER_DISABLE_NETWORK="0")
        result = subprocess.run([*command, "update", "--no-audit", "--prefer-source", *flags], cwd=project,
                                env=settings, capture_output=True, text=True, timeout=15)
        assert result.returncode == 0, result
        checkout = project / "vendor/fixture/legacy-path/Legacy/Lib"
        assert (checkout / ".git").is_dir()
        assert subprocess.check_output(["git", "-C", str(checkout), "rev-parse", "HEAD"],
                                       text=True, timeout=15).strip() == revision
        result = subprocess.run([*command, "remove", "fixture/legacy-path", "--no-audit", *flags], cwd=project,
                                env=settings, capture_output=True, text=True, timeout=15)
        assert result.returncode == 0 and not checkout.exists(), result
    print("Target-dir install, offline cache, path and Git sources, PSR-0, binaries, update and removal matched")


def verify_exec(root, official, native, env):
    project = root / "exec-project"
    project.mkdir()
    bins = root / "external-binaries"
    bins.mkdir()
    tools = project / "tools"
    tools.mkdir()
    manifest = {
        "name": "fixture/exec",
        "config": {"bin-dir": str(bins)},
        "bin": ["tools/local"],
    }
    (project / "composer.json").write_text(json.dumps(manifest))
    payload = (
        '#!/bin/sh\nprintf "cwd=%s\\n" "$(basename "$PWD")"\n'
        'printf "dev=%s\\n" "${COMPOSER_DEV_MODE-unset}"\nprintf "[%s]\\n" "$@"\nexit 7\n'
    )
    for path in [bins / "probe", bins / "probe.bat", bins / "solo.bat", bins / ".hidden", tools / "local"]:
        path.write_text(payload)
        path.chmod(0o755)
    (bins / "directory").mkdir()
    expected = "Available binaries:\n- directory\n- probe\n- solo.bat\n- local (local)\n"
    for command in (official, native):
        def execute(*args, status=0, extra_env=None):
            proc = subprocess.run(
                [*command, "--working-dir", str(project), "exec", "--no-ansi", "--no-plugins",
                 "--no-interaction", *args], cwd=root, env=env | (extra_env or {}),
                capture_output=True, text=True, timeout=10,
            )
            assert proc.returncode == status, (command, args, proc.stdout, proc.stderr)
            return proc
        assert execute("--list").stdout == expected
        assert execute().stdout == expected
        result = execute("probe", "--", "--flag", "two words", "a'b", "", status=7)
        assert result.stdout == "cwd=exec-project\ndev=unset\n[--flag]\n[two words]\n[a'b]\n[]\n"
        assert "handling the __exec_command event returned with error code 7" in result.stderr
        assert execute("./tools/local", "direct", status=7).stdout.endswith("[direct]\n")
        assert execute("printf ready").stdout == "ready"
        execute("nonexistent-composer-exec-fixture", status=127)
        assert execute("--list", extra_env={"COMPOSER_BIN_DIR": str(tools)}).stdout == (
            "Available binaries:\n- local\n- local (local)\n"
        )
    print("Exec binary listing, working directory, PATH, arguments and process status matched")


def verify_validate(root, official, native, env):
    project = root / "validate-project"
    project.mkdir()
    manifest = project / "composer.json"
    lock = project / "composer.lock"
    env = {**env, "COMPOSER_ROOT_VERSION": "1.0.0"}
    clean = {"name": "fixture/validate", "description": "Validation fixture", "license": "MIT"}
    flags = ["--no-plugins", "--no-interaction", "--no-ansi"]

    def compare(args, status, same_output=True):
        outputs = []
        for command in (official, native):
            result = subprocess.run([*command, "validate", *flags, *args], cwd=project, env=env,
                                    capture_output=True, text=True, timeout=30)
            assert result.returncode == status, (command, args, result.stdout, result.stderr)
            outputs.append((result.stdout, result.stderr))
        if same_output:
            assert outputs[0] == outputs[1], (args, outputs)
        return outputs[1]

    compare([], 3)
    manifest.write_text('{"name":')
    compare([], 1, same_output=False)
    manifest.write_text(json.dumps({**clean, "config": {"lock": "false"}}))
    assert "config.lock" in compare([], 1, same_output=False)[1]
    manifest.write_text(json.dumps(clean))
    assert compare([], 0)[0] == "./composer.json is valid\n"
    alternate = project / "other.json"
    alternate.write_text(json.dumps(clean))
    compare(["other.json"], 0)
    manifest.write_text(json.dumps({"name": clean["name"], "private-key": 1}))
    compare([], 2)
    compare(["--no-check-publish"], 0)
    compare(["--no-check-publish", "--strict"], 1)
    manifest.write_text(json.dumps({**clean, "version": "1.1.0", "require": {"fixture/wild": "*", "fixture/precise": "1.2.0"}}))
    _, warnings = compare(["--strict"], 1)
    assert "unbound version constraints" in warnings and "exact version constraints" in warnings
    compare(["--no-check-all", "--no-check-version", "--strict"], 0)
    manifest.write_text(json.dumps({**clean, "require": {"fixture/missing": "^1"}, "config": {"lock": False}}))
    lock.write_text(json.dumps({"content-hash": "stale", "packages": [], "packages-dev": []}))
    original = lock.read_bytes()
    compare([], 0)
    compare(["--check-lock"], 0)
    manifest.write_text(json.dumps({**clean, "require": {"fixture/missing": "^1"}}))
    compare([], 2)
    compare(["--no-check-lock", "--strict"], 0)
    compare(["--check-lock", "--no-check-lock"], 2)
    assert lock.read_bytes() == original
    lock.unlink()

    manifest.write_text(json.dumps(clean))
    dependency = project / "vendor/fixture/dep"
    dependency.mkdir(parents=True)
    (dependency / "composer.json").write_text(json.dumps({"name": "fixture/dep", "description": "Dependency"}))
    index = project / "vendor/composer"
    index.mkdir()
    (index / "installed.json").write_text(json.dumps({
        "packages": [{"name": "fixture/dep", "version": "1.0.0", "version_normalized": "1.0.0.0",
                      "type": "library", "install-path": "../fixture/dep"}],
        "dev": True, "dev-package-names": [],
    }))
    compare(["--with-dependencies", "--strict"], 1)
    compare(["--strict"], 0)

    prefix = json.dumps(clean)[:-1] + ',\n'
    duplicates = [
        ('"extra": {\n  "a": 1,\n  "\\u0061": {\n    "value": 2\n  }\n}', "a", 6),
        ('"extra": {\n  "outer": 1,\n  "outer": {\n    "inner": 1,\n    "inner": 2\n  }\n}', "inner", 6),
        ('"extra": {\n  "array": [{"x": 1,\n    "x": null}]\n}', "x", 4),
        ('"extra": {"a": 1, "a": 2, "b": 3, "b": 4}', "a", 2),
    ]
    for document, key, line in duplicates:
        manifest.write_text(prefix + document + "\n}")
        _, diagnostics = compare(["--strict"], 1)
        assert diagnostics.count("is a duplicate") == 1
        assert f"Key {key} is a duplicate in ./composer.json at line {line}" in diagnostics
        compare([], 0)
    manifest.write_text(prefix + '"extra": {"a":null,"a":2,"nested":[{"a":1},{"a":2}],"text":"{\\\"a\\\":3}"}\n}')
    compare(["--strict"], 0)
    manifest.write_bytes((prefix + '"extra":{"nested":{"x":1,\n"x":2}}}').replace("\n", "\r\n").encode())
    assert "Key x is a duplicate in ./composer.json at line 3" in compare(["--strict"], 1)[1]

    for fields, status, diagnostic in [
        ({"license": "MIT"}, 0, None),
        ({"license": "MIT\n"}, 0, None),
        ({"license": "proprietary OR (Apache-2.0 AND MIT)"}, 0, None),
        ({"license": "GPL-2.0+ WITH Classpath-exception-2.0"}, 0, None),
        ({"license": "DocumentRef-local:LicenseRef-custom"}, 0, None),
        ({"license": "none"}, 0, None),
        ({"license": ["GPL-2.0", "gpl-2.0+", "MIT"]}, 1, "gpl-2.0-or-later"),
        ({"license": "GFDL-1.1"}, 1, "is a deprecated SPDX license identifier"),
        ({"license": " MIT "}, 1, "must not contain extra spaces"),
        ({"license": "MIT WITH No-such-exception"}, 1, "is not a valid SPDX"),
        ({"license": "Bad/许可证"}, 1, r"Bad\/\u8bb8\u53ef\u8bc1"),
        ({"license": "Bad", "time": "2000-01-01"}, 0, None),
        ({"license": "GPL-2.0+", "time": "2000-01-01"}, 1, "GPL-2.0-or-later"),
    ]:
        manifest.write_text(json.dumps({**clean, **fields}))
        _, warnings = compare(["--strict"], status)
        if diagnostic:
            assert diagnostic in warnings, warnings
    manifest.write_text(json.dumps({**clean, "license": ["MIT", 3]}))
    compare(["--strict"], 1, same_output=False)
    print("Validate schema, publish checks, lock diagnostics and dependency exit status matched")


def verify_show(root, official, native, env):
    project = root / "show-project"
    project.mkdir()
    app = {
        "name": "fixture/app", "version": "dev-branch", "version_normalized": "dev-branch",
        "description": "App fixture", "license": ["MIT"], "require": {"fixture/interface": "^1"},
        "support": {"source": "https://example.test/project"},
        "source": {"type": "git", "url": "https://example.test/repo", "reference": "1" * 40},
        "autoload": {"psr-4": {"Fixture\\": "src"}, "files": ["entry.php"]},
    }
    core = {"name": "fixture/core", "version": "v1.0.0", "type": "metapackage",
            "provide": {"fixture/interface": "1.0"}}
    dev = {"name": "fixture/tools", "version": "1.0.0", "type": "metapackage", "abandoned": True}
    manifest = {"name": "fixture/root", "require": {"fixture/app": "*"},
                "require-dev": {"fixture/tools": "*"}}
    lock = {"packages": [app, core], "packages-dev": [dev]}
    index = project / "vendor/composer"
    index.mkdir(parents=True)
    (project / "vendor/fixture/app").mkdir(parents=True)
    (project / "composer.json").write_text(json.dumps(manifest))
    (project / "composer.lock").write_text(json.dumps(lock))
    (index / "installed.json").write_text(json.dumps({
        "packages": [{**app, "install-path": "../fixture/app"}, core, dev],
        "dev": True, "dev-package-names": ["fixture/tools"],
    }))
    env = {**env, "COMPOSER_ROOT_VERSION": "1.1.0", "COLUMNS": "80"}
    flags = ["--no-ansi", "--no-plugins", "--no-interaction"]

    def compare(*args, as_json=False, status=0):
        outputs = []
        for command in (official, native):
            result = subprocess.run([*command, "show", *flags, *args,
                                     *(["--format=json"] if as_json else [])],
                                    cwd=project, env=env, capture_output=True, text=True, timeout=20)
            assert result.returncode == status, (command, args, result.stdout, result.stderr)
            if not status:
                outputs.append(json.loads(result.stdout) if as_json else result.stdout)
        if outputs:
            assert outputs[0] == outputs[1], (args, outputs)
            return outputs[1]

    assert "dev-branch 1111111" in compare()
    for mode, key in [([], "installed"), (["--locked"], "locked")]:
        all_packages = compare(*mode, as_json=True)[key]
        assert [entry["name"] for entry in all_packages] == ["fixture/app", "fixture/core", "fixture/tools"]
        assert all_packages[0]["source"] == "https://example.test/project"
        assert all_packages[0]["version"] == "dev-branch 1111111"
        prod = compare(*mode, "--no-dev", "--name-only", as_json=True)[key]
        assert [entry["name"] for entry in prod] == ["fixture/app", "fixture/core"]
        assert compare(*mode, "--no-dev", "--direct", "--name-only") == "fixture/app\n"
        assert compare(*mode, "--path", as_json=True)[key][1]["path"] is None
        assert compare(*mode, "fixture/a*", as_json=True)[key][0]["name"] == "fixture/app"
        assert compare(*mode, "missing/*", as_json=True) == []
        assert compare(*mode, "fixture/app", "dev-branch", as_json=True)["licenses"][0]["osi"] == "MIT"
        assert "provides\nfixture/interface 1.0\n" in compare(*mode, "fixture/core")
        compare(*mode, "--direct", "fixture/core", status=1)
    assert compare("--self", as_json=True)["versions"] == ["1.1.0"]
    assert compare("--self", "--name-only") == "fixture/root\n"
    print("Show installed and locked packages, reachability, text and JSON matched")

    app["require"].update({"ext-fixture": "*", "fixture/core": "^1", "php": "^8"})
    core["provide"]["ext-fixture"] = "*"
    core["require"] = {"fixture/app": "dev-branch", "fixture/missing": "^1"}
    (project / "composer.lock").write_text(json.dumps(lock))
    (index / "installed.json").write_text(json.dumps({
        "packages": [{**app, "install-path": "../fixture/app"}, core, dev],
        "dev": True, "dev-package-names": ["fixture/tools"],
    }))
    for mode in [[], ["--locked"]]:
        tree = compare(*mode, "--tree", "fixture/app", as_json=True)["installed"]
        assert len(tree) == 1 and tree[0]["name"] == "fixture/app"
        direct = {dep["name"]: dep for dep in tree[0]["requires"]}
        branch = direct["fixture/core"]
        assert branch["installed"] == "v1.0.0"
        assert branch["requires"] == [
            {"name": "fixture/app", "version": "dev-branch", "installed": "dev-branch"},
            {"name": "fixture/missing", "version": "^1"},
        ]
        assert "requires" not in direct["fixture/interface"]
        assert direct["ext-fixture"]["requires"] == branch["requires"]
        assert direct["php"] == {"name": "php", "version": "^8"}
        assert "(circular dependency aborted here)" in compare(*mode, "--tree", "fixture/app")
        full = compare(*mode, "--tree", as_json=True)["installed"]
        assert [entry["name"] for entry in full] == ["fixture/app", "fixture/tools"]
        root = compare(*mode, "--tree", "--no-dev", as_json=True)["installed"]
        assert [entry["name"] for entry in root] == ["fixture/app"]
    assert compare("--self", "--tree", as_json=True)["installed"][0]["requires"] == [
        {"name": "fixture/app", "version": "*"}
    ]
    compare("--tree", "--path", status=1)
    print("Show dependency trees, cycles, missing versions and virtual packages matched")


def dependency_query_output(result):
    stdout = result.stdout
    prefix = "php 8.5.0 Package overridden via config.platform, actual: "
    if stdout.startswith(prefix):
        _, _, tree = stdout.partition("\n")
        stdout = prefix + "<runtime>\n" + tree
    return result.returncode, stdout, result.stderr


def verify_depends(root, official, native, env, flags, run):
    project = root / "depends"
    project.mkdir()
    packages = [
        {"name": "fixture/a", "require": {"fixture/b": "*", "fixture/virtual": "*"}},
        {"name": "fixture/b", "require": {"fixture/c": "^1"}, "conflict": {"fixture/c": "<1"}},
        {"name": "fixture/c", "provide": {"fixture/virtual": "1.0"}, "description": "Leaf"},
        {"name": "fixture/replacer", "replace": {"fixture/old": "self.version"}},
    ]
    manifest = {
        "name": "fixture/depends", "version": "1.0.0",
        "require": {"fixture/a": "*", "fixture/replacer": "*", "php": ">=8"},
        "require-dev": {"fixture/c": "*"},
        "config": {"vendor-dir": "deps", "platform": {"php": "8.5.0"}},
        "repositories": [{"packagist.org": False}, {"type": "package", "package": [
            dict(package, version="1.0.0", type="metapackage") for package in packages
        ]}],
    }
    config = project / "composer.json"
    config.write_text(json.dumps(manifest))

    def query(*args, status=0):
        results = [subprocess.run(
            [*command, *args, *flags], cwd=project, env=env, capture_output=True, text=True,
        ) for command in (official, native)]
        first, second = map(dependency_query_output, results)
        assert first == second and first[0] == status, (args, first, second)

    query("why", "fixture/a", status=1)
    run([*official, "update", "--no-audit", *flags], project)
    lock = project / "composer.lock"
    before = (config.read_bytes(), lock.read_bytes(), vendor_snapshot(project / "deps", True))
    for source in ([], ["--locked"]):
        for target in ("fixture/a", "fixture/c", "fixture/virtual", "fixture/replacer", "fixture/old", "php"):
            for mode in ([], ["-r"], ["-t"]):
                query("depends", *mode, *source, target)
        query("why", *source, "php-64bit", status=1)
    assert (config.read_bytes(), lock.read_bytes(), vendor_snapshot(project / "deps", True)) == before
    print("Reverse dependency tables and trees, providers, replacements and platform overrides matched")


def verify_prohibits(root, official, native, env, flags, run):
    project = root / "prohibits"
    project.mkdir()
    packages = [
        {"name": "fixture/a", "require": {"fixture/b": "^1"}},
        {"name": "fixture/b", "require": {"fixture/c": "^1"}},
        {"name": "fixture/c"},
        {"name": "fixture/d", "conflict": {"fixture/c": "^2"}},
    ]
    manifest = {
        "name": "fixture/prohibits", "version": "1.0.0",
        "require": {"fixture/a": "^1", "php": "^8.5"},
        "require-dev": {"fixture/d": "^1"},
        "config": {"vendor-dir": "deps", "platform": {"php": "8.5.0"}},
        "repositories": [{"packagist.org": False}, {"type": "package", "package": [
            dict(package, version="1.0.0", type="metapackage") for package in packages
        ]}],
    }
    config = project / "composer.json"
    config.write_text(json.dumps(manifest))
    run([*official, "update", "--no-audit", *flags], project)
    candidates = [
        {"name": "fixture/a", "require": {"fixture/b": "^2", "fixture/d": "^2", "php": "^9"}},
        {"name": "fixture/b", "require": {"ext-missing-fixture": "*", "fixture/c": "^2"}},
        {"name": "fixture/c", "conflict": {"fixture/d": "^1"}},
    ]
    # Expose new candidates through Composer's lazy repository format.
    repository = root / "prohibits-repository"
    repository.mkdir()
    (repository / "packages.json").write_text(json.dumps({
        "packages": {}, "metadata-url": repository.as_uri() + "/p2/%package%.json",
        "available-packages": [package["name"] for package in candidates],
    }))
    (repository / "p2" / "fixture").mkdir(parents=True)
    for package in candidates:
        name = package["name"]
        path = repository / "p2" / f"{name}.json"
        path.write_text(json.dumps({"packages": {
            name: [dict(package, version="2.0.0", type="metapackage")]
        }}))
        path.with_name(f"{path.stem}~dev.json").write_text(json.dumps({"packages": {name: []}}))
    manifest["repositories"].append({"type": "composer", "url": repository.as_uri()})
    config.write_text(json.dumps(manifest))
    lock = project / "composer.lock"
    before = (config.read_bytes(), lock.read_bytes(), vendor_snapshot(project / "deps", True))

    for source in ([], ["--locked"]):
        for name, version, status in [
            ("fixture/a", "^1", 0), ("fixture/a", "^2", 1), ("fixture/b", "^2", 1),
            ("fixture/c", "^2", 1), ("fixture/d", "^2", 1), ("php", "7.4.1", 1),
            ("php", "^8.5", 0), ("php", "*", 1),
        ]:
            for mode in ([], ["--recursive"], ["--tree"]):
                args = ["why-not", *source, *mode, name, version, *flags]
                outputs = []
                for command in (official, native):
                    result = subprocess.run([*command, *args], cwd=project, env=env,
                                            capture_output=True, text=True)
                    outputs.append(dependency_query_output(result))
                assert outputs[0] == outputs[1] and outputs[0][0] == status, (args, outputs)
    assert (config.read_bytes(), lock.read_bytes(), vendor_snapshot(project / "deps", True)) == before
    print("Version blockers, targeted repository candidates, conflicts and platform diagnostics matched")


def verify_fund(root, official, native, env, flags):
    project = root / "fund"
    project.mkdir()
    manifest = {
        "name": "fixture/fund", "version": "1.0.0",
        "config": {"vendor-dir": "deps"}, "repositories": [{"packagist.org": False}],
    }
    config = project / "composer.json"
    config.write_text(json.dumps(manifest))

    def compare(*args, status=0):
        results = []
        for command in (official, native):
            result = subprocess.run([*command, "fund", *args, *flags], cwd=project, env=env,
                                    capture_output=True, text=True)
            results.append((result.returncode, result.stdout, result.stderr))
        assert results[0] == results[1] and results[0][0] == status, (args, results)
        return results[1][1]

    assert compare("--format=json") == "[]\n"
    compare()
    compare("--format=xml", status=1)
    installed = project / "deps" / "composer" / "installed.json"
    installed.parent.mkdir(parents=True)

    def package(name, funding, **fields):
        return {"name": name, "version": "1.0.0", "type": "metapackage",
                "funding": funding, **fields}

    github = {"type": "github", "url": "https://github.com/sponsor-me"}
    shared = {"type": "custom", "url": "https://fund.example/shared"}
    invalid = {"type": "custom", "url": ""}
    packages = [
        package("fixture/z", [github, shared, invalid]),
        package("other/b", [{"url": "https://fund.example/other"}]),
        package("fixture/a", [github, shared]),
        package("fixture/missing", []),
    ]
    for data in ({"packages": packages, "dev": True}, packages):
        installed.write_text(json.dumps(data))
        output = compare("-f", "json")
        assert json.loads(output)["fixture"] == {
            "https://github.com/sponsors/sponsor-me": ["z", "a"],
            "https://fund.example/shared": ["z", "a"],
        }
        compare()

    repository = root / "fund-repository"
    (repository / "p2" / "fixture").mkdir(parents=True)
    (repository / "packages.json").write_text(json.dumps({
        "packages": {}, "metadata-url": repository.as_uri() + "/p2/%package%.json",
        "available-packages": ["fixture/a", "fixture/z"],
    }))
    for name, branch in (("fixture/a", True), ("fixture/z", False)):
        path = repository / "p2" / f"{name}~dev.json"
        path.write_text(json.dumps({"packages": {name: [
            package(name, [{"url": "https://fund.example/branch"}],
                    version="dev-main", **{"default-branch": branch})
        ]}}))
    manifest["repositories"].extend([
        {"type": "package", "package": package("fixture/a", [])},
        {"type": "composer", "url": repository.as_uri()},
    ])
    config.write_text(json.dumps(manifest))
    before = (config.read_bytes(), installed.read_bytes())
    output = compare("--format=json")
    assert json.loads(output)["fixture"] == {
        "https://fund.example/branch": ["a"],
        "https://github.com/sponsors/sponsor-me": ["z"],
        "https://fund.example/shared": ["z"],
    }
    compare()
    assert (config.read_bytes(), installed.read_bytes()) == before
    print("Funding groups, default-branch lookup, installed fallback and output formats matched")


def verify_bump(root, official, native, env, flags):
    cases = [
        ("caret", "^1.2", "1.3.2", "^1.3.2"),
        ("tilde", "~1.2", "1.3.0", "^1.3"),
        ("tilde-patch", "~1.2.0", "1.2.4", "~1.2.4"),
        ("zero", "^0.2", "0.2.5", "^0.2.5"),
        ("zero-tilde", "~0.2", "0.2.5", "~0.2"),
        ("wildcard", "1.*", "1.3.2", "^1.3.2"),
        ("wildcard-patch", "1.2.*", "1.2.4", "1.2.*"),
        ("any", "*", "3.4.2", ">=3.4.2"),
        ("equivalent", "~1.3", "1.3.0", "~1.3"),
        ("bounds", ">=1.2 <2.0", "1.3.2", ">=1.3.2 <2.0"),
        ("union", "^1.2 || ^2.0", "1.3.2", "^1.3.2 || ^2.0"),
        ("covered", "^1.2 || <2.0", "1.3.2", "^1.2 || <2.0"),
        ("stable", "^1.2-stable", "1.3.2", "^1.2-stable"),
        ("branch", "^1.2@dev", "dev-main", "^1.4@dev"),
    ]
    available = [
        {"name": f"fixture/{name}", "version": version, "type": "metapackage",
         **({"extra": {"branch-alias": {"dev-main": "1.4.x-dev"}}} if name == "branch" else {})}
        for name, _, version, _ in cases
    ]
    manifest = {
        "name": "fixture/bump", "version": "1.0.0", "type": "project",
        "require": {**{f"fixture/{name}": old for name, old, _, _ in cases[:-1]}, "php": ">=8"},
        "require-dev": {"fixture/branch": "^1.2@dev"},
        "repositories": [{"packagist.org": False}, {"type": "package", "package": available}],
    }
    project = root / "bump"
    project.mkdir()
    config = project / "composer.json"
    lock = project / "composer.lock"
    config.write_text(json.dumps(manifest, indent=4) + "\n")

    def execute(command, *args):
        proc = subprocess.run([*command, *args, *flags], cwd=project, env=env,
                              capture_output=True, text=True)
        return proc.returncode, proc.stdout, proc.stderr

    initial = execute(official, "update", "--no-install", "--no-audit")
    assert initial[0] == 0, initial
    before = (config.read_bytes(), lock.read_bytes())
    original_age = 1_700_000_000
    for options, expected in [
        ([], 1), (["--dev-only"], 1), (["--no-dev-only"], 1),
        (["FIXTURE/CAR*:^1"], 1), (["fixture/wildcard-patch"], 0),
    ]:
        first, second = [execute(command, "bump", "--dry-run", *options) for command in (official, native)]
        assert first == second and first[0] == expected, (options, first, second)
        assert (config.read_bytes(), lock.read_bytes()) == before
    outputs = []
    for command in (official, native):
        config.write_bytes(before[0])
        lock.write_bytes(before[1])
        os.utime(lock, (original_age, original_age))
        status, stdout, stderr = execute(command, "bump")
        assert status == 0 and not stderr, (command, stdout, stderr)
        outputs.append((stdout, config.read_bytes(), json.loads(lock.read_bytes())))
        assert lock.stat().st_mtime == original_age
        assert execute(command, "install", "--dry-run")[0] == 0
        assert execute(command, "bump", "--dry-run")[0] == 0
    assert outputs[0] == outputs[1], (outputs[0][0], outputs[1][0])
    bumped = json.loads(config.read_bytes())
    requirements = bumped["require"] | bumped["require-dev"]
    assert {name: requirements[f"fixture/{name}"] for name, *_ in cases} == {
        name: version for name, _, _, version in cases
    }
    old = json.loads(before[1])
    new = outputs[1][2]
    assert {key: value for key, value in new.items() if key != "content-hash"} == {
        key: value for key, value in old.items() if key != "content-hash"
    }
    assert old["content-hash"] != new["content-hash"]
    bumped["require"]["php"] = "^8.5"
    config.write_text(json.dumps(bumped))
    first, second = [execute(command, "bump") for command in (official, native)]
    assert first == second and first[0] == 2, (first, second)
    lock.unlink()
    config.write_bytes(before[0])
    installed = project / "vendor" / "composer" / "installed.json"
    installed.parent.mkdir(parents=True)
    installed.write_text(json.dumps({"packages": available, "dev": True}))
    first, second = [execute(command, "bump", "--dry-run") for command in (official, native)]
    assert first == second and first[0] == 1, (first, second)
    print("Constraint bumps, filters, installed fallback, lock hash and dry-run results matched")


def verify_bump_after_update(root, official, native, env, flags):
    repo = root / "bump-update-repository"
    repo.mkdir()
    project = root / "bump-update"
    project.mkdir()
    config = project / "composer.json"
    lock = project / "composer.lock"
    manifest = {
        "name": "fixture/bump-update", "version": "1.0.0", "type": "project",
        "require": {"fixture/prod": "^1.0", "fixture/unchanged": "^1.0"},
        "require-dev": {"fixture/dev": "^1.0"},
        "repositories": [{"packagist.org": False}, {"type": "composer", "url": repo.as_uri()}],
    }

    def publish(latest, broken=False):
        entries = {}
        for name in ("fixture/prod", "fixture/dev", "fixture/unchanged"):
            versions = ["1.1.0"]
            if latest and name != "fixture/unchanged":
                versions.append("1.2.0")
            entries[name] = {}
            for version in versions:
                package = {"name": name, "version": version, "type": "metapackage"}
                if broken and name == "fixture/prod" and version == "1.2.0":
                    package.update(type="library", dist={
                        "type": "zip", "url": (repo / "missing.zip").as_uri(),
                    })
                entries[name][version] = package
        (repo / "packages.json").write_text(json.dumps({"packages": entries}))

    def execute(command, *args):
        return subprocess.run([*command, "update", "--no-audit", *args, *flags],
                              cwd=project, env=env, capture_output=True, text=True)

    publish(False)
    config.write_text(json.dumps(manifest, indent=4) + "\n")
    initial = execute(official, "--no-install")
    assert initial.returncode == 0, initial.stderr
    baseline = lock.read_bytes()
    publish(True)
    for mode, args, expected, bumps in [
        ("dev", [], 0, ("^1.0", "^1.2")),
        (True, ["--bump-after-update", "no-dev"], 0, ("^1.2", "^1.0")),
        (False, ["--bump-after-update"], 0, ("^1.2", "^1.2")),
        (False, ["--bump-after-update=dev"], 0, ("^1.0", "^1.2")),
        (False, [], 0, ("^1.0", "^1.0")),
        (True, ["--dry-run"], 1, ("^1.0", "^1.0")),
        (True, ["--lock"], 0, ("^1.0", "^1.0")),
    ]:
        results = []
        for command in (official, native):
            lock.write_bytes(baseline)
            config.write_text(json.dumps(dict(manifest, config={"bump-after-update": mode}), indent=4) + "\n")
            source = config.read_bytes()
            result = execute(command, "--no-install", *args)
            assert result.returncode == expected, (command, mode, args, result.stdout, result.stderr)
            after = json.loads(config.read_bytes())
            assert (after["require"]["fixture/prod"], after["require-dev"]["fixture/dev"]) == bumps
            assert after["require"]["fixture/unchanged"] == "^1.0"
            if "--dry-run" in args:
                assert "require.fixture/prod: ^1.2" in result.stdout
                assert "require-dev.fixture/dev: ^1.2" in result.stdout
                assert (config.read_bytes(), lock.read_bytes()) == (source, baseline)
            results.append((result.stdout, "Bumping dependencies" in result.stderr,
                            config.read_bytes(), json.loads(lock.read_bytes())))
            if "--dry-run" not in args and "--lock" not in args:
                follow_up = execute(command, "--no-install", *args)
                assert follow_up.returncode == 0 and "Bumping dependencies" not in follow_up.stderr
        assert results[0] == results[1], (mode, args, results)

    for command in (official, native):
        for args, status in [(["--dry-run"], 1), ([], 0)]:
            lock.unlink(missing_ok=True)
            disabled = dict(manifest, config={"lock": False, "bump-after-update": "dev"})
            config.write_text(json.dumps(disabled, indent=4) + "\n")
            result = execute(command, "--no-install", *args)
            assert result.returncode == status and "Bumping dependencies" in result.stderr, result
            assert not lock.exists()
            expect = "^1.0" if args else "^1.2"
            assert json.loads(config.read_bytes())["require-dev"]["fixture/dev"] == expect

    publish(True, broken=True)
    for command in (official, native):
        lock.write_bytes(baseline)
        config.write_text(json.dumps(dict(manifest, config={"bump-after-update": True}), indent=4) + "\n")
        source = config.read_bytes()
        result = execute(command)
        assert result.returncode and "Bumping dependencies" not in result.stderr, result
        assert config.read_bytes() == source
    print("Update bumps matched config and CLI scope, changed packages, dry runs, disabled locks and failed installs")


def verify_licenses(root, official, native, env, flags, run):
    project = root / "licenses"
    project.mkdir()
    manifest = {
        "name": "fixture/licenses", "version": "dev-main", "license": "MIT",
        "extra": {"branch-alias": {"dev-main": "1.0.x-dev"}},
        "config": {"vendor-dir": "deps"},
        "repositories": [{"packagist.org": False}],
    }
    config = project / "composer.json"
    config.write_text(json.dumps(manifest))

    def compare(*args):
        results = []
        for command in (official, native):
            result = subprocess.run([*command, "licenses", *args, *flags], cwd=project,
                                    env=env, capture_output=True)
            results.append((result.returncode, result.stdout, result.stderr))
        assert results[0] == results[1] and results[0][0] == 0, (args, results)
        return results[1][1]

    for format in ("text", "json", "summary"):
        compare(f"--format={format}")
    packages = [
        {"name": "fixture/main", "license": ["BSD-3-Clause", "MIT"],
         "require": {"fixture/virtual": "*"}},
        {"name": "fixture/provider", "license": "自定义", "provide": {"fixture/virtual": "1.0"}},
        {"name": "fixture/unknown"},
        {"name": "fixture/branch", "version": "dev-main", "license": "MIT",
         "extra": {"branch-alias": {"dev-main": "1.4.x-dev"}},
         "source": {"type": "git", "url": "https://example.com/repo", "reference": "a" * 40}},
        {"name": "fixture/default", "version": "dev-main", "default-branch": True, "license": "ISC"},
        {"name": "fixture/dev", "license": "GPL-3.0-only"},
    ]
    manifest["repositories"].append({"type": "package", "package": [
        {"version": "1.0.0", "type": "metapackage", **package} for package in packages
    ]})
    manifest["require"] = {
        "fixture/main": "*", "fixture/branch": "dev-main as 2.0.x-dev",
        "fixture/default": "dev-main", "fixture/unknown": "*",
    }
    manifest["require-dev"] = {"fixture/dev": "*", "fixture/provider": "*"}
    config.write_text(json.dumps(manifest))
    run([*official, "update", "--no-audit", *flags], project)
    lock_path = project / "composer.lock"
    installed = project / "deps" / "composer" / "installed.json"
    before = (config.read_bytes(), lock_path.read_bytes(), installed.read_bytes())
    for source in ([], ["--locked"]):
        for scope in ([], ["--no-dev"]):
            for format in ("text", "json", "summary"):
                output = compare("-f", format, *source, *scope)
                if format == "json":
                    licenses = json.loads(output)
                    assert licenses["version"] == "1.0.x-dev"
                    dependencies = licenses["dependencies"]
                    assert ("fixture/dev" in dependencies) == (not scope)
                    assert dependencies["fixture/provider"]["license"] == ["自定义"]
                    assert dependencies["fixture/unknown"]["license"] == []
                    assert dependencies["fixture/branch"]["version"] == (
                        "2.0.x-dev aaaaaaa" if source else "dev-main aaaaaaa"
                    )
    assert (config.read_bytes(), lock_path.read_bytes(), installed.read_bytes()) == before
    installed.write_text(json.dumps(json.loads(before[2])["packages"]))
    compare("--format=json", "--no-dev")
    print("Installed and locked licenses, aliases, production filtering and report formats matched")


def verify_suggests(root, official, native, env, flags, run):
    project = root / "suggests"
    project.mkdir()
    manifest = {
        "name": "fixture/suggests", "version": "2.0.0",
        "config": {"vendor-dir": "deps", "platform": {"ext-fixture": "1.0.0"}},
        "require": {"fixture/main": "*"},
        "require-dev": {"fixture/dev": "*"},
        "suggest": {
            "fixture/zeta": "<info>root</info>\nsecond\tline",
            "fixture/alpha": "",
            "fixture/version": " self.version ",
            "fixture/virtual": "already provided",
            "fixture/substitute": "already replaced",
            "ext-fixture": "configured platform package",
        },
        "minimum-stability": "dev",
        "repositories": [{"packagist.org": False}, {"type": "package", "package": [
            {"name": "fixture/main", "version": "1.0.0", "type": "metapackage",
             "provide": {"fixture/virtual": "1.0"},
             "replace": {"fixture/substitute": "1.0"},
             "require": {"fixture/transitive": "dev-main"},
             "suggest": {"fixture/zeta": "shared", "fixture/virtual": "own capability"}},
            {"name": "fixture/transitive", "version": "dev-main", "type": "metapackage",
             "extra": {"branch-alias": {"dev-main": "1.0.x-dev"}},
             "suggest": {"fixture/transitive-extra": " self.version "}},
            {"name": "fixture/dev", "version": "1.0.0", "type": "metapackage",
             "suggest": {"fixture/dev-extra": "0"}},
        ]}],
    }
    config = project / "composer.json"
    config.write_text(json.dumps(manifest))
    lock = project / "composer.lock"

    def compare(*args, status=0, command="suggests"):
        results = []
        for implementation in (official, native):
            result = subprocess.run([*implementation, command, *args, *flags], cwd=project,
                                    env=env, capture_output=True, timeout=15)
            results.append((result.returncode, result.stdout, result.stderr))
        assert results[0] == results[1] and results[0][0] == status, (args, results)
        return results[1][1]

    compare("--by-package", "--by-suggestion")
    run([*official, "update", "--no-audit", *flags], project)
    installed = project / "deps/composer/installed.json"
    before = (config.read_bytes(), lock.read_bytes(), installed.read_bytes())
    output = compare()
    assert b"2 additional suggestions" in output and b"fixture/dev-extra" in output
    assert b"already provided" not in output and b"own capability" in output
    assert b"already replaced" not in output and b"ext-fixture" not in output
    compare("--by-package", "--by-suggestion", "--all")
    compare("--by-suggestion", "--no-dev")
    compare("--list", "-a", command="suggest")
    compare("--list", "FIXTURE/TRANSITIVE", "fixture/main")
    compare("fixture/missing", "fixture/other", "fixture/dev", "--no-dev", status=1)
    compare("fixture/virtual", status=1)
    compare("ext-fixture", "composer-plugin-api")
    assert (config.read_bytes(), lock.read_bytes(), installed.read_bytes()) == before

    lock.unlink()
    compare("--all", "--no-dev", "fixture/dev")
    installed.write_text(json.dumps(json.loads(before[2])["packages"]))
    compare("--list", "--all")
    print("Locked and installed suggestions, group order, providers, aliases and dev filtering matched")


def verify_global(root, official, native, env, flags):
    caller = root / "global-caller"
    caller.mkdir()
    local = caller / "composer.json"
    local.write_text(json.dumps({"name": "fixture/caller", "version": "1.0.0"}))
    alternate = caller / "alternate.json"
    alternate.write_text('{"name":"fixture/alternate","version":"1.0.0"}')
    untouched = (local.read_bytes(), alternate.read_bytes())
    archive = root / "global-command.zip"
    with zipfile.ZipFile(archive, "w") as output:
        output.writestr(
            "package/fixture-command",
            '#!/bin/sh\nprintf "argument=[%s] composer=[%s]\\n" "$1" "${COMPOSER-unset}"\nexit 7\n',
        )
    manifest = {
        "name": "fixture/global", "version": "1.0.0", "description": "Fixture global home",
        "license": "MIT", "config": {"vendor-dir": "global-deps"},
        "repositories": [{"packagist.org": False}, {"type": "package", "package": [
            {"name": "fixture/global-command", "version": "1.0.0", "bin": ["fixture-command"],
             "dist": {"type": "zip", "url": archive.as_uri()}},
        ]}],
    }
    reports = []
    for label, command in (("official", official), ("rust", native)):
        home = caller / f"global home {label}"
        environment = env | {"COMPOSER_HOME": str(home), "COMPOSER": str(alternate),
                             "COMPOSER_DISABLE_NETWORK": "0"}
        path = home / "composer.json"

        def execute(*args, status=0, global_command="global", overrides=None):
            result = subprocess.run([*command, global_command, *args], cwd=caller,
                                    env=environment | (overrides or {}),
                                    capture_output=True, timeout=30)
            assert result.returncode == status, (args, result)
            announcement = (overrides or {}).get("COMPOSER_HOME", str(home))
            banner = f"Changed current directory to {announcement}\n".encode()
            assert result.stderr.startswith(banner), result
            return result.stdout, result.stderr[len(banner):]

        execute("require", "fixture/global-command:1.0.0", "--no-update", *flags)
        assert path.is_file() and json.loads(path.read_bytes())["require"] == {
            "fixture/global-command": "1.0.0",
        }
        path.write_text(json.dumps(manifest | {"require": {"fixture/global-command": "1.0.0"}}))
        execute("update", "--no-audit", *flags)
        assert (home / "composer.lock").is_file()
        vendor = home / "global-deps"
        assert (vendor / "fixture/global-command/fixture-command").is_file()
        assert (vendor / "bin/fixture-command").is_file()
        snapshot = vendor_snapshot(vendor, True)
        lock = (home / "composer.lock").read_bytes()
        shutil.rmtree(vendor)
        execute("install", *flags)
        assert vendor_snapshot(vendor, True) == snapshot
        assert (home / "composer.lock").read_bytes() == lock
        query_flags = [flag for flag in flags if flag != "--no-scripts"]
        show = execute("show", "fixture/global-command", "--format=json", *query_flags)
        assert show == execute("show", "fixture/global-command", "--format=json", *query_flags,
                               global_command="g", overrides={"COMPOSER_HOME": home.name})
        child = execute("exec", *query_flags, "fixture-command", "--", "two words", status=7)
        assert child[0] == b"argument=[two words] composer=[unset]\n"
        config = execute("validate", "--no-check-lock", *flags)
        package = json.loads(show[0])
        package["path"] = str(Path(package["path"]).relative_to(home))
        assert package["path"] == "global-deps/fixture/global-command"
        reports.append((snapshot, package, show[1], child, config))
        execute("remove", "fixture/global-command", "--no-audit", *flags)
        assert not (vendor / "fixture/global-command").exists()
        assert (local.read_bytes(), alternate.read_bytes()) == untouched
        assert not (caller / "composer.lock").exists() and not (caller / "vendor").exists()
    assert reports[0] == reports[1], reports
    print("Global home creation, require/update, query, binary arguments and exit code, and removal matched")


def verify_config(root, official, native, env, flags):
    project = root / "config"
    project.mkdir()
    home = project / "home"
    manifest = project / "composer.json"
    lock = project / "composer.lock"
    lock.write_text('{"packages":[],"packages-dev":[]}\n')
    original_lock = lock.read_bytes()
    env = env | {"COMPOSER_HOME": str(home), "COMPOSER_CACHE_DIR": str(project / "cache")}
    flags = [flag for flag in flags if flag != "--no-scripts"]
    reports = []
    for command in (official, native):
        if home.exists():
            shutil.rmtree(home)
        (project / "auth.json").unlink(missing_ok=True)
        manifest.write_text('{"name":"fixture/config","version":"1.0.0","config":{"vendor-dir":"./deps"}}\n')
        (project / "alt.json").write_text('{"name":"fixture/custom","version":"1.0.0"}\n')

        def execute(*args, expected=0, overrides=None):
            result = subprocess.run([*command, "config", *args, *flags], cwd=project,
                                    env=env | (overrides or {}), capture_output=True, timeout=20)
            assert result.returncode == expected, (args, result)
            return result.stdout, result.stderr

        outputs = [execute("--list", "--source")]
        outputs.append(execute("--global", "bin-dir", "--source"))
        execute("--global", "process-timeout", "41")
        execute("--global", "sort-packages", "true")
        outputs.append(execute("process-timeout", "--source"))
        outputs.append(execute("process-timeout", "--source", overrides={"COMPOSER_PROCESS_TIMEOUT": "9"}))
        outputs.append(execute("bin-dir", "--absolute", "--source"))
        outputs.append(execute("bin-dir", "--source"))
        execute("platform.php", "8.3.4")
        execute("platform.ext-fixture", "false")
        execute("cache-files-maxsize", "128MiB")
        outputs.append(execute("cache-files-maxsize"))
        execute("allow-plugins.fixture/plugin", "true")
        execute("extra.alpha", "--json", '{"z":1,"m":[4]}')
        execute("extra.alpha", "--json", "--merge", '{"a":2,"z":3}')
        execute("suggest.fixture/cli", "Optional", "CLI")
        execute("scripts.check", "echo first", "echo second")
        execute("repositories.fallback", "composer", "https://fallback.invalid")
        execute("repo.primary", "composer", "https://primary.invalid")
        execute("repo.local", "--append", '{"type":"path","url":"packages/*"}')
        execute("repo.packagist.org", "false")
        execute("http-basic.example.invalid", "fixture-user", "fixture-password")
        assert "fixture-password" not in manifest.read_text()
        auth = project / "auth.json"
        assert auth.stat().st_mode & 0o777 == 0o600
        outputs.append(execute("http-basic.example.invalid"))
        saved_auth = json.loads(auth.read_bytes())
        for key in ("platform", "allow-plugins.fixture/plugin", "extra.alpha", "suggest.fixture/cli", "repositories"):
            outputs.append(execute(key))
        execute("--file", "alt.json", "description", "test config file")
        execute("--unset", "platform.ext-fixture")
        execute("--unset", "repositories.fallback")
        execute("--unset", "http-basic.example.invalid")
        before_invalid = manifest.read_bytes()
        execute("extra.alpha", "--json", "not JSON", expected=1)
        assert manifest.read_bytes() == before_invalid
        assert lock.read_bytes() == original_lock
        reports.append((outputs, saved_auth, json.loads(auth.read_bytes()),
                        json.loads(manifest.read_bytes()), json.loads((project / "alt.json").read_bytes()),
                        json.loads((home / "config.json").read_bytes())))
    assert reports[0] == reports[1], [
        (index, left, right) for index, (left, right) in
        enumerate(zip(reports[0], reports[1])) if left != right
    ]
    handoff = root / "config-handoff"
    handoff.mkdir()
    (handoff / "composer.json").write_text(json.dumps({
        "name": "fixture/config-handoff", "version": "1.0.0",
        "require": {"fixture/meta": "1.0.0"},
    }))
    for args in (("vendor-dir", "deps"),
                 ("repo.fixture", '{"type":"package","package":{"name":"fixture/meta","version":"1.0.0","type":"metapackage"}}'),
                 ("repo.packagist.org", "false")):
        subprocess.run([*native, "config", *args, *flags], cwd=handoff, env=env,
                       check=True, capture_output=True, timeout=20)
    subprocess.run([*official, "update", "--no-audit", *flags], cwd=handoff, env=env,
                   check=True, capture_output=True, timeout=20)
    assert (handoff / "deps/composer/installed.json").is_file()
    assert json.loads((handoff / "composer.lock").read_bytes())["packages"][0]["name"] == "fixture/meta"
    print("Project and global config, sources, paths, repositories, JSON and private auth matched")


def verify_config_actions(root, official, native, env, flags):
    reports = []
    for label, command in (("official", official), ("native", native)):
        project = root / f"config-actions-{label}"
        project.mkdir()
        home = project / "home"
        manifest = project / "composer.json"
        alt = project / "alt.json"
        manifest.write_text(json.dumps({
            "name": "fixture/actions", "version": "1.0.0",
            "repositories": {"legacy": {"type": "composer", "url": "https://legacy.invalid"}},
            "config": {"policy": False},
        }))
        alt.write_text("{}\n")

        def execute(*args, error=None):
            result = subprocess.run([*command, *args, *flags], cwd=project,
                                    env=env | {"COMPOSER_HOME": str(home)},
                                    capture_output=True, text=True, timeout=20)
            assert result.returncode == (1 if error else 0), (args, result)
            if error:
                message = " ".join(result.stderr.split())
                assert error in message, (args, result.stderr)
            return result.stdout

        def repositories(path=manifest):
            return json.loads(path.read_bytes()).get("repositories")

        outputs = [execute("repo", "list")]
        execute("repo", "add", "first", "vcs", "https://first.invalid")
        execute("repository", "add", "last", "path", "packages/*", "--append")
        execute("repo", "add", "mid", '{"type":"composer","url":"https://mid.invalid"}', "--before=legacy")
        execute("repo", "add", "next", "vcs", "https://next.invalid", "--after", "legacy")
        assert [item["name"] for item in repositories()] == ["first", "mid", "legacy", "next", "last"]
        execute("repo", "add", "mid", "vcs", "https://replacement.invalid", "--after", "next")
        outputs.append(execute("repo", "ls"))
        execute("repo", "seturl", "legacy", "https://updated.invalid")
        outputs.append(execute("repo", "get-url", "legacy"))
        execute("repo", "rm", "first")
        execute("repo", "disable", "packagist")
        outputs.append(execute("repo", "list"))
        execute("repo", "enable", "packagist.org")
        outputs.append(execute("repo", "geturl", "packagist.org"))
        execute("repo", "remove", "packagist")
        outputs.append(execute("repo", "show"))
        execute("repo", "add", "inline", '{"type":"package","package":{"name":"fixture/sample","version":"1.0.0"}}')
        outputs.append(execute("repo", "list"))
        execute("repo", "get-url", "inline", error="The inline repository does not have a URL")
        execute("repo", "get-url", "missing", error="There is no missing repository defined")
        unchanged = manifest.read_bytes()
        execute("repo", "add", "fail", "vcs", "https://fail.invalid", "--before", "missing",
                error='The referenced repository "missing" does not exist.')
        execute("repo", "add", "fail", "vcs", "https://fail.invalid", "--before", "mid",
                "--after", "next", error="You can not combine --before and --after")
        execute("repo", "disable", "mid", error="Only packagist.org can be enabled/disabled")
        assert manifest.read_bytes() == unchanged
        execute("repo", "--global", "add", "global", "vcs", "https://global.invalid")
        outputs.append(execute("repo", "get-url", "global"))
        outputs.append(execute("repo", "--global", "list"))
        execute("repo", "--file=alt.json", "add", "alternate", "vcs", "https://alt.invalid")
        execute("repo", "--file", "alt.json", "--global", "list", error="--file and --global can not be combined")
        execute("repo", "--file", "missing.json", "list", error='File "missing.json" cannot be found')

        execute("policy", "add-source", "custom", "url", "https://policy.invalid/first")
        execute("policy", "add-source", "custom", ' {"type":"url","url":"https://policy.invalid/second"}')
        unchanged = manifest.read_bytes()
        outputs.append(execute("policy", "ADD-SOURCE", "custom", "url", "https://policy.invalid/first"))
        execute("policy", "add-source", "cooldown", "url", "https://policy.invalid/",
                error='Built-in dependency policy "cooldown" does not support sources.')
        execute("policy", "add-source", "ignore-custom", "url", "https://policy.invalid/",
                error='starts with reserved prefix "ignore"')
        execute("policy", "add-source", "security", "url", "https://policy.invalid/",
                error='"security" is reserved for future use.')
        execute("policy", "add-source", "custom", "url", "http://policy.invalid/",
                error='must start with "https://"')
        execute("policy", "add-source", "custom", '{"url":"https://policy.invalid/"}',
                error='Source configuration is missing the "type" field.')
        execute("policy", "add-source", "custom", "path", "https://policy.invalid/",
                error='Unsupported source type "path".')
        execute("config", "policy.custom.sources", "--json", "[]",
                error="Setting dependency policy sources is not supported")
        assert manifest.read_bytes() == unchanged
        execute("policy", "--global", "add-source", "global", "url", "https://policy.invalid/global")
        execute("policy", "--file=alt.json", "add-source", "alternate", "url", "https://policy.invalid/alt")
        execute("policy", "add-source", "removed", "url", "https://policy.invalid/removed")
        execute("config", "--unset", "policy.removed.sources")
        assert "removed" not in json.loads(manifest.read_bytes())["config"]["policy"]
        global_config = home / "config.json"
        assert global_config.stat().st_mode & 0o777 == 0o600
        reports.append((outputs, repositories(), json.loads(manifest.read_bytes()),
                        json.loads(alt.read_bytes()), json.loads(global_config.read_bytes())))
    assert reports[0] == reports[1], [(left, right) for left, right in zip(*reports) if left != right]
    handoff = root / "repo-handoff"
    handoff.mkdir()
    (handoff / "composer.json").write_text(json.dumps({
        "name": "fixture/repo-handoff", "version": "1.0.0",
        "require": {"fixture/dependency": "1.0.0"},
    }))
    dependency = {"name": "fixture/dependency", "version": "1.0.0", "type": "metapackage"}
    for args in (("add", "inline", json.dumps({"type": "package", "package": dependency})),
                 ("disable", "packagist.org")):
        subprocess.run([*native, "repo", *args, *flags], cwd=handoff, env=env,
                       check=True, capture_output=True, timeout=20)
    for command in (native, official):
        subprocess.run([*command, "update", "--no-install", "--no-audit", *flags],
                       cwd=handoff, env=env, check=True, capture_output=True, timeout=20)
        packages = json.loads((handoff / "composer.lock").read_bytes())["packages"]
        assert [package["name"] for package in packages] == [dependency["name"]]
    print("Repository ordering, Packagist toggles, resolution and custom policy source edits matched")


def verify_global_repositories(root, official, native, env, flags):
    root = root / "global-repositories"
    root.mkdir()
    archive = root / "template.zip"
    with zipfile.ZipFile(archive, "w") as output:
        output.writestr("project/composer.json", '{"name":"fixture/template","version":"1.0.0"}')

    def repo(name, version, **fields):
        return {"type": "package", "package": {
            "name": name, "version": version, "type": "metapackage", **fields,
        }}

    shared = repo("fixture/priority", "1.0.0")
    global_only = repo("fixture/global-only", "1.2.0")
    repositories = {
        "shared": shared,
        "extra": global_only,
        "blocked": {"type": "composer", "url": (root / "absent-index").as_uri()},
        "local": {"type": "path", "url": "local",
                  "options": {"reference": "config", "symlink": False}},
        "template": repo("fixture/template", "1.0.0", type="project",
                         dist={"type": "zip", "url": archive.as_uri()}),
        "packagist.org": False,
    }
    common = {
        "name": "fixture/global-repos", "version": "1.0.0",
        "require": {"fixture/priority": "*", "fixture/global-only": "*", "fixture/path-global": "*"},
    }
    reports = []
    for label, command in (("official", official), ("rust", native)):
        project = root / label
        home = project / "home"
        home.mkdir(parents=True)
        for directory in (project, home):
            local = directory / "local"
            local.mkdir()
            (local / "composer.json").write_text('{"name":"fixture/path-global","version":"1.0.0"}\n')
        home_config = home / "config.json"
        environment = env | {"COMPOSER_HOME": str(home), "COMPOSER_ROOT_VERSION": "1.0.0",
                             "COMPOSER_DISABLE_NETWORK": "0"}

        def execute(*args, expected=0):
            result = subprocess.run([*command, *args, *flags], cwd=project, env=environment,
                                    capture_output=True, timeout=30)
            assert result.returncode == expected, (args, result)
            return result

        def lock(path):
            return json.loads(path.read_bytes())

        home_config.write_text(json.dumps({"repositories": repositories}))
        manifest = project / "composer.json"
        original = json.dumps(common | {"repositories": {
            "shared": repo("fixture/priority", "2.0.0"), "blocked": False,
        }})
        manifest.write_text(original)
        execute("update", "--no-install", "--no-audit")
        named = lock(project / "composer.lock")
        assert {package["name"]: package["version"] for package in named["packages"]} == {
            "fixture/global-only": "1.2.0", "fixture/path-global": "1.0.0", "fixture/priority": "2.0.0",
        }
        assert manifest.read_text() == original

        home_config.write_text(json.dumps({"repositories": [
            shared, global_only, repositories["local"], repositories["template"], {"packagist.org": False},
        ]}))
        original = json.dumps(common | {"repositories": [repo("fixture/priority", "3.0.0")]})
        manifest.write_text(original)
        execute("update", "--no-install", "--no-audit")
        numbered = lock(project / "composer.lock")
        assert numbered["packages"][-1]["version"] == "3.0.0"
        assert named["content-hash"] != numbered["content-hash"]
        assert manifest.read_text() == original

        execute("global", "require", "fixture/global-only:1.2.0", "--no-install", "--no-audit")
        global_lock = lock(home / "composer.lock")
        assert [package["name"] for package in global_lock["packages"]] == ["fixture/global-only"]
        execute("create-project", "fixture/template", "created", "--no-install", "--no-audit")
        assert (project / "created/composer.json").read_text() == '{"name":"fixture/template","version":"1.0.0"}'
        execute("create-project", "fixture/template", "explicit", "--no-install", "--no-audit",
                "--repository", json.dumps(repo("fixture/unrelated", "1.0.0")), expected=1)
        assert not (project / "explicit").exists()
        reports.append((named, numbered, global_lock))
    assert reports[0] == reports[1], reports
    print("Global repository fallback, project priority, lock hashes, global require and create-project matched")


def verify_outdated(root, official, native, env, flags, run):
    project = root / "outdated"
    project.mkdir()
    now = datetime.now(timezone.utc).replace(microsecond=0)
    recent = (now - timedelta(days=2, hours=3, minutes=15)).isoformat()
    packages = []

    def add(name, version, **metadata):
        packages.append({
            "name": f"fixture/{name}", "version": version, "type": "metapackage",
            "description": f"{name} description", "time": "2025-01-05T12:00:00+00:00",
            **metadata,
        })

    add("main", "1.0.0", require={"fixture/transitive": "0.1.0"})
    add("main", "1.0.1")
    add("main", "1.1.0")
    add("main", "1.2.0", time=recent)
    add("main", "2.0.0", require={"php": ">=9.0"})
    add("transitive", "0.1.0")
    add("transitive", "0.1.1")
    add("transitive", "0.2.0")
    add("dev", "1.0.0")
    add("dev", "1.1.0", abandoned="fixture/replacement")
    add("current", "1.0.0")
    config = project / "composer.json"
    manifest = {
        "name": "fixture/outdated", "version": "1.0.0",
        "require": {"fixture/main": "1.0.0", "fixture/current": "1.0.0"},
        "require-dev": {"fixture/dev": "1.0.0"},
        "config": {"platform": {"php": "8.5.0"}},
        "repositories": [{"packagist.org": False}, {"type": "package", "package": packages}],
    }
    config.write_text(json.dumps(manifest))
    run([*official, "update", "--no-audit", *flags], project)
    lock = project / "composer.lock"
    inventory = project / "vendor/composer/installed.json"
    before = [path.read_bytes() for path in (config, lock, inventory)]
    env = env | {"COLUMNS": "100"}
    options = [flag for flag in flags if flag != "--no-scripts"]

    def compare(*args, status=0, command="outdated", detail=False):
        results = []
        for cli in (official, native):
            result = subprocess.run([*cli, command, *args, *options], cwd=project, env=env,
                                    capture_output=True, timeout=20)
            stdout = json.loads(result.stdout) if detail and result.stdout else result.stdout
            results.append((result.returncode, stdout, result.stderr))
        assert results[0] == results[1] and results[0][0] == status, (args, results)
        return results[1][1]

    default = json.loads(compare("--format=json"))["installed"]
    assert {row["name"]: row["latest"] for row in default} == {
        "fixture/main": "1.2.0", "fixture/dev": "1.1.0", "fixture/transitive": "0.2.0",
    }
    for args in (("--all",), ("--locked",), ("--direct", "--no-dev"), ("--sort-by-age",),
                 ("--major-only",), ("--minor-only",), ("--patch-only",),
                 ("--ignore=fixture/d*", "fixture/*"), ("nothing/*", "--strict"),
                 ("--ignore-platform-req=php",), ("--cooldown-period", "14 days")):
        compare("--format=json", *args)
    compare("--format=json", "--strict", status=1)
    compare("--format=json", "fixture/main", "--strict", detail=True, status=1)
    compare("--format=json", "fixture/dev", "--strict", detail=True)
    compare("fixture/main", "--cooldown-period", "14 days")
    compare("fixture/dev")
    compare("--format=json", "--latest", "--locked", command="show")
    compare("--format=json", "--outdated", command="show")
    compare()
    compare("--all", "--direct")
    compare("--sort-by-age", "--cooldown-period", "14 days")
    assert [path.read_bytes() for path in (config, lock, inventory)] == before
    print("Outdated/latest output, SemVer filters, platform, cooldown and strict status matched")


def verify_archive(root, official, native, env, flags):
    parent = root / "archive"
    project = parent / "project"
    project.mkdir(parents=True)
    archive = parent / "template.zip"
    with zipfile.ZipFile(archive, "w") as output:
        output.writestr("package/composer.json", json.dumps({
            "name": "fixture/template", "version": "2.0.0",
            "archive": {"name": "download", "exclude": ["hidden"]},
        }))
        output.writestr("package/file.txt", "published")
        output.writestr("package/hidden", "not in archive")
    manifest = project / "composer.json"
    manifest.write_text(json.dumps({
        "name": "fixture/archive", "version": "1.2.3",
        "archive": {"name": "fixture-project", "exclude": ["/skip", "docs/**", "!docs/readme"]},
        "repositories": [{"packagist.org": False}, {"type": "package", "package": {
            "name": "fixture/template", "version": "2.0.0", "type": "library",
            "dist": {"type": "zip", "url": archive.as_uri(), "reference": "a" * 40},
        }}],
    }))
    original = manifest.read_bytes()
    (project / ".gitattributes").write_text("notes export-ignore\n")
    (project / ".gitignore").write_text("content/\n")
    for directory in (".git", "docs", "content", "empty"):
        (project / directory).mkdir()
    for name in (".git/HEAD", "docs/readme", "docs/omit", "content/main", "notes", "skip",
                 "fixture-project-0.9.0.zip"):
        (project / name).write_text(f"content of {name}\n")
    (project / "content/main").chmod(0o755)
    (project / "link").symlink_to("content/main")
    outside = parent / "outside"
    outside.write_text("outside content")
    (project / "vendor/composer").mkdir(parents=True)
    (project / "outside").symlink_to(outside)
    (project / "broken").symlink_to("missing")
    (project / "directory-link").symlink_to("content")
    env = env | {"COMPOSER_DISABLE_NETWORK": "0"}

    def snapshot(path, fmt):
        if fmt == "zip":
            with zipfile.ZipFile(path) as stream:
                return {entry.filename.rstrip("/"): (entry.is_dir(), None if entry.is_dir()
                        else stream.read(entry.filename), (entry.external_attr >> 16) & 0o7777)
                        for entry in stream.infolist()}
        with tarfile.open(path) as stream:
            return {entry.name.rstrip("/"): (entry.isdir(),
                    stream.extractfile(entry).read() if entry.isfile() else None, entry.mode)
                    for entry in stream.getmembers()}

    outputs = []
    for label, command in (("official", official), ("rust", native)):
        target = parent / label

        def execute(fmt, filename, *args):
            result = subprocess.run([*command, "archive", "--format", fmt, "--dir", str(target), *args, *flags],
                                    cwd=project, env=env, capture_output=True, timeout=30)
            assert result.returncode == 0, (fmt, args, result)
            path = target / (filename + "." + fmt)
            assert (project / result.stdout.decode().strip()).resolve() == path.resolve(), result
            return snapshot(path, fmt)

        formats = {fmt: execute(fmt, "fixture-project-1.2.3") for fmt in ("zip", "tar", "tar.gz", "tar.bz2")}
        for fmt, tree in formats.items():
            expected = {".gitattributes", ".gitignore", "composer.json", "content/main", "docs/readme", "empty",
                        "vendor/composer"}
            if fmt == "zip":
                expected.add("link")
            assert set(tree) == expected, (fmt, tree)
            assert tree["content/main"][2] == 0o755 and tree["empty"][0]
        all_files = execute("zip", "custom", "--file", "custom", "--ignore-filters")
        assert {"docs/omit", "notes", "skip", "fixture-project-0.9.0.zip"} <= all_files.keys()
        assert {".git/HEAD", "outside", "broken", "directory-link"}.isdisjoint(all_files)
        remote = execute("zip", "download-" + "a" * 40 + "-zip", "fixture/template", "2.0.0")
        assert set(remote) == {"composer.json", "file.txt"}
        assert manifest.read_bytes() == original
        empty_config = json.loads(original)
        empty_config["archive"]["exclude"] = ["*"]
        manifest.write_text(json.dumps(empty_config))
        assert set(execute("zip", "hidden-only", "--file", "hidden-only")) == {".gitattributes", ".gitignore"}
        empty_config["archive"]["exclude"] += [".gitattributes", ".gitignore"]
        manifest.write_text(json.dumps(empty_config))
        for fmt in ("zip", "tar"):
            assert execute(fmt, "empty", "--file", "empty") == {}
        manifest.write_bytes(original)
        outputs.append((formats, all_files, remote))
    assert outputs[0] == outputs[1]
    print("Archive ZIP/TAR formats, file modes, filters, symlinks and remote naming matched")


def verify_root_git_version(root, official, native, env, flags):
    project = root / "root-git-version"
    project.mkdir()
    git_env = {key: value for key, value in env.items()
               if key not in ("COMPOSER_ROOT_VERSION", "GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE")}
    manifest = {
        "name": "fixture/git-root", "type": "project",
        "provide": {"fixture/git-virtual": "self.version"},
        "repositories": [{"packagist.org": False}],
    }
    config = project / "composer.json"
    config.write_text(json.dumps(manifest))

    def git(*args):
        return subprocess.run([
            "git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.com", *args,
        ], cwd=project, env=git_env, capture_output=True, text=True, check=True).stdout.strip()

    def execute(command, *args, environment=git_env, cwd=project):
        options = [flag for flag in flags if args[0] != "show" or flag != "--no-scripts"]
        result = subprocess.run([*command, *args, *options], cwd=cwd, env=environment,
                                capture_output=True, text=True)
        assert result.returncode == 0, (command, args, result.stdout, result.stderr)
        return result.stdout

    git("init", "-q", "-b", "main")
    git("add", "composer.json")
    git("commit", "-qm", "Root fixture")
    execute(official, "update", "--no-install", "--no-audit")
    lock = project / "composer.lock"
    baseline = (config.read_bytes(), lock.read_bytes())

    def compare(pretty, normalized, expected_reference=None, environment=git_env):
        reference = git("rev-parse", "HEAD") if expected_reference is True else expected_reference
        installed_results = []
        reports = []
        for command in (official, native):
            execute(command, "install", environment=environment)
            result = subprocess.run([official[0], "-r", """
                $data = require 'vendor/composer/installed.php';
                $pkg = $data['root'];
                echo json_encode([
                    $pkg['pretty_version'], $pkg['version'], $pkg['reference'],
                    $data['versions']['fixture/git-virtual']['provided']
                ]);
            """], cwd=project, env=environment, capture_output=True, text=True, check=True)
            installed_results.append(json.loads(result.stdout))
            reports.append(execute(command, "licenses", "--format=json", environment=environment))
        assert installed_results == [[pretty, normalized, reference, [pretty]]] * 2, installed_results
        assert reports[0] == reports[1], reports

    compare("dev-main", "dev-main", True)
    git("checkout", "-qb", "1.2.x")
    git("commit", "-qm", "Numeric branch", "--allow-empty")
    compare("1.2.x-dev", "1.2.9999999.9999999-dev", True)
    git("checkout", "-qb", "v2.5.x", "main")
    git("commit", "-qm", "Prefixed numeric branch", "--allow-empty")
    compare("2.5.x-dev", "2.5.9999999.9999999-dev", True)
    git("checkout", "-qb", "feature/example", "main")
    git("commit", "-qm", "Feature branch", "--allow-empty")
    compare("1.2.x-dev", "1.2.9999999.9999999-dev", True)
    git("tag", "v3.4.5")
    git("checkout", "-q", "--detach", "HEAD")
    compare("v3.4.5", "3.4.5.0", True)
    compare("4.5.x-dev", "4.5.9999999.9999999-dev",
            environment=git_env | {"COMPOSER_ROOT_VERSION": "4.5-DeV"})
    assert (config.read_bytes(), lock.read_bytes()) == baseline

    config.write_text(json.dumps(dict(manifest, version="2.1.0")))
    compare("2.1.0", "2.1.0.0", environment=git_env | {"COMPOSER_ROOT_VERSION": "4.5-dev"})
    config.write_bytes(baseline[0])
    git("checkout", "-q", "main")
    nested = project / "nested"
    nested.mkdir()
    (nested / "composer.json").write_bytes(baseline[0])
    reports = [execute(command, "licenses", "--format=json", cwd=nested) for command in (official, native)]
    assert reports[0] == reports[1]
    assert json.loads(reports[1])["version"] == f"dev-main {git('rev-parse', 'HEAD')[:7]}"

    consumer = {
        "name": "fixture/consumer", "version": "1.0.0", "type": "metapackage",
        "require": {"fixture/git-virtual": "dev-main"},
    }
    config.write_text(json.dumps(dict(manifest, require={"fixture/consumer": "*"}, repositories=[
        {"packagist.org": False}, {"type": "package", "package": consumer},
    ])))
    results = []
    for command in (official, native):
        lock.unlink(missing_ok=True)
        execute(command, "update", "--no-install", "--no-audit")
        execute(command, "install")
        results.append(json.loads(lock.read_bytes()))
    assert results[0] == results[1]
    reference = git("rev-parse", "HEAD")
    summaries = [json.loads(execute(command, "show", "--self", "--format=json"))
                 for command in (official, native)]
    assert summaries[0]["versions"] == summaries[1]["versions"] == ["dev-main"], summaries
    assert summaries[0]["source"]["reference"] == summaries[1]["source"]["reference"] == reference
    why = [execute(command, "why", "--locked", "fixture/consumer") for command in (official, native)]
    assert why[0] == why[1] and "dev-main" in why[1], why
    print("Git root versions, commit references, explicit overrides and self.version graph checks matched")


def verify_non_git_root_versions(root, official, native, env, flags):
    checked = []
    vcs_env = {key: value for key, value in env.items() if key != "COMPOSER_ROOT_VERSION"}
    fixtures = root / "non-git"
    fixtures.mkdir()

    def vcs(directory, *args):
        result = subprocess.run(args, cwd=directory, env=vcs_env, capture_output=True, text=True)
        assert result.returncode == 0, (args, result.stderr)
        return result.stdout

    def manifest(project, name, **fields):
        data = {"name": f"fixture/{name}", "type": "project",
                "repositories": [{"packagist.org": False}], **fields}
        (project / "composer.json").write_text(json.dumps(data))

    def compare(project, expected=None, install=False):
        results = []
        for command in (official, native):
            result = subprocess.run([*command, "licenses", "--format=json", *flags],
                                    cwd=project, env=vcs_env, capture_output=True, text=True)
            assert result.returncode == 0, (command, result.stderr)
            results.append((result.stdout, result.stderr))
        assert results[0] == results[1], (project.name, results)
        version = json.loads(results[1][0])["version"]
        assert version != "1.0.0+no-version-set"
        if expected is not None:
            assert version == expected, (project.name, version, expected)

        if install:
            installed = []
            for command in (official, native):
                vcs(project, *command, "update", "--no-audit", "--no-install", *flags)
                vcs(project, *command, "install", *flags)
                installed.append(json.loads(vcs(project, official[0], "-r", """
                    $data = require 'vendor/composer/installed.php';
                    echo json_encode(array_intersect_key($data['root'], array_flip([
                        'pretty_version', 'version', 'reference'
                    ])));
                """)))
            assert installed[0] == installed[1], installed
            assert installed[1]["pretty_version"] == version

    if shutil.which("hg", path=vcs_env.get("PATH")):
        project = fixtures / "mercurial"
        project.mkdir()
        vcs(project, "hg", "init")
        manifest(project, "hg-root")
        vcs(project, "hg", "add", "composer.json")
        vcs(project, "hg", "commit", "-u", "Fixture", "-m", "Fixture")
        compare(project, "dev-default", install=True)
        vcs(project, "hg", "branch", "2.4.x")
        vcs(project, "hg", "commit", "-u", "Fixture", "-m", "Numeric branch")
        compare(project, "2.4.x-dev")
        vcs(project, "hg", "branch", "feature")
        vcs(project, "hg", "commit", "-u", "Fixture", "-m", "Feature branch")
        compare(project)
        checked.append("Mercurial")

    if shutil.which("fossil", path=vcs_env.get("PATH")):
        repo = fixtures / "fixture.fossil"
        project = fixtures / "fossil"
        project.mkdir()
        vcs(project, "fossil", "init", str(repo), "--admin-user", "fixture")
        vcs(project, "fossil", "open", str(repo))
        manifest(project, "fossil-root")
        compare(project, install=True)
        vcs(project, "fossil", "user", "default", "fixture")
        vcs(project, "fossil", "add", "composer.json")
        vcs(project, "fossil", "commit", "-m", "Fixture", "--tag", "v2.3.4", "--no-warnings", "--no-prompt")
        compare(project)
        checked.append("Fossil")

    if all(shutil.which(tool, path=vcs_env.get("PATH")) for tool in ("svn", "svnadmin")):
        repo = fixtures / "svn-repository"
        vcs(fixtures, "svnadmin", "create", str(repo))
        base = repo.as_uri()
        vcs(fixtures, "svn", "mkdir", f"{base}/trunk", f"{base}/releases", f"{base}/branches", "-m", "Layout")
        vcs(fixtures, "svn", "copy", f"{base}/trunk", f"{base}/releases/1.5.x", "-m", "Tag")
        vcs(fixtures, "svn", "copy", f"{base}/trunk", f"{base}/branches/develop", "-m", "Branch")
        for label, path, expected in [
            ("trunk", "trunk", "trunk"), ("branch", "branches/develop", "dev-develop"),
            ("tag", "releases/1.5.x", "1.5.x-dev"),
        ]:
            project = fixtures / f"svn-{label}"
            vcs(fixtures, "svn", "checkout", f"{base}/{path}", str(project))
            manifest(project, f"svn-{label}", **{"tags-path": "releases"})
            compare(project, expected, install=label == "trunk")
        checked.append("SVN")

    if checked:
        print("Root version reports matched for", ", ".join(checked))


def verify_show_platform(root, official, native, env):
    project = root / "show-platform"
    project.mkdir()
    bare = root / "show-platform-bare"
    bare.mkdir()
    manifest = {
        "name": "fixture/show-platform",
        "require": {"php": "^8"},
        "config": {"platform": {
            "php": "8.4.0", "ext-ctype": False, "ext-missing-fixture": False,
            "ext-Custom-Fixture": "3.0", "lib-fixture": "4.5.6",
        }},
    }
    path = project / "composer.json"
    path.write_text(json.dumps(manifest))
    env = {**env, "COMPOSER_ROOT_VERSION": "1.0.0"}
    flags = ["--no-ansi", "--no-plugins", "--no-interaction"]

    def show(command, *args, status=0, cwd=project, json_format=True):
        result = subprocess.run([*command, "show", "--platform", *flags, *args,
                                 *(["--format=json"] if json_format else [])],
                                cwd=cwd, env=env, text=True, capture_output=True, timeout=20)
        assert result.returncode == status, (command, args, result.stdout, result.stderr)
        if status == 0:
            return json.loads(result.stdout) if json_format else result.stdout

    results = []
    for command in (official, native):
        bare_info = show(command, "composer-plugin-api", cwd=bare)
        assert bare_info["versions"] == ["2.11.0"] and "path" not in bare_info
        assert show(command, "composer", cwd=bare, json_format=False).endswith("names    : composer\n")
        selected = show(command, "php*")["platform"]
        rows = {package["name"]: package for package in selected}
        assert set(rows) == {"php", "php-64bit", "php-ipv6", "ext-ctype"}
        assert rows["php"]["direct-dependency"] and rows["php"]["version"] == "8.4.0"
        assert "Package disabled via config.platform" in rows["ext-ctype"]["description"]
        rows["ext-ctype"]["version"] = "<runtime>"
        for name in ("php", "php-64bit", "php-ipv6"):
            rows[name]["description"] = rows[name]["description"].split(",")[0]
        package = show(command, "ext-custom-fixture")
        assert package["name"] == "ext-Custom-Fixture" and package["names"] == ["ext-custom-fixture"]
        assert package["type"] == "library" and package["versions"] == ["3.0"]
        assert show(command, "lib-fixture")["versions"] == ["4.5.6"]
        assert show(command, "lib-zlib")["description"] == "The zlib library"
        assert show(command, "lib-pdo_pgsql-libpq")["description"] == "libpq for pdo_pgsql"
        assert show(command, "lib-pdo_sqlite-sqlite")["name"] == "lib-pdo_sqlite-sqlite"
        assert "lib-zip" in show(command, "lib-zip-libzip")["names"]
        assert show(command, "lib-icu")["description"] == "The ICU unicode and globalization support library"
        assert "lib-dom-libxml" in show(command, "lib-libxml")["provides"]
        assert "lib-xsl" in show(command, "lib-libxslt")["replaces"]
        assert show(command, "lib-openssl")["description"].startswith("OpenSSL ")
        tree = show(command, "--tree")["installed"]
        assert [item["name"] for item in tree] == ["php"]
        show(command, "ext-ctype", status=1)
        show(command, "--direct", status=1)
        results.append((rows, bare_info, package))
    assert results[0] == results[1], results
    manifest["config"]["platform"] = {"php": False}
    path.write_text(json.dumps(manifest))
    for command in (official, native):
        show(command, status=1)
    print("Show platform inventory, overrides, disabled packages and bare-directory mode matched")


if __name__ == "__main__":
    main()
