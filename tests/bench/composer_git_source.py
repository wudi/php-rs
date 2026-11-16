#!/usr/bin/env python3
"""Compare locked Git installs and VCS cache handoff with Composer 2.11.2."""

import argparse
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import threading
import zipfile


def run(command, cwd, env, *, success=True, stderr=False):
    result = subprocess.run(command, cwd=cwd, env=env, capture_output=True, text=True)
    assert (result.returncode == 0) == success, (command, result.stdout, result.stderr)
    return (result.stderr if stderr else result.stdout).strip()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("phar", type=Path)
    parser.add_argument("--php", default=shutil.which("php"))
    parser.add_argument("--php-rs", type=Path, default=Path("target/release/php-rs"))
    args = parser.parse_args()
    official = [args.php, str(args.phar.resolve(strict=True))]
    native = [str(args.php_rs.resolve(strict=True)), "composer"]
    flags = ["--no-interaction", "--no-scripts", "--no-plugins"]
    revision = subprocess.check_output([*official, "--version"], text=True, stderr=subprocess.PIPE)
    assert "Composer version 2.11.2 " in revision, revision
    with tempfile.TemporaryDirectory(prefix="composer-git-") as tmp:
        root = Path(tmp).resolve()
        verify(root, official, native, flags)
        verify_status(root, official, native, flags)


def verify_status(root, official, native, flags):
    project = root / "status"
    project.mkdir()
    remote = root / "status-source"
    remote.mkdir()
    env = {key: value for key, value in os.environ.items() if not key.startswith("COMPOSER")}
    env.update(COMPOSER_HOME=str(root / "status-home"), COMPOSER_ROOT_VERSION="1.0.0")

    def git(path, *args):
        return run(["git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                    "-c", "commit.gpgsign=false", *args], path, env)

    git(remote, "init", "-q", "-b", "main")
    (remote / "tracked.txt").write_text("original\n")
    git(remote, "add", "tracked.txt")
    git(remote, "commit", "-qm", "Original")
    reference = git(remote, "rev-parse", "HEAD")
    archive = project / "package.zip"
    with zipfile.ZipFile(archive, "w") as output:
        output.writestr("package/edit.txt", "original\n")
        output.writestr("package/remove.txt", "remove me\n")
    local = project / "local"
    local.mkdir()
    (local / "composer.json").write_text(json.dumps({"name": "fixture/path-status", "version": "1.0"}))
    (local / "file.txt").write_text("local\n")
    manifest = {
        "name": "fixture/status", "version": "1.0.0",
        "config": {"vendor-dir": "deps"},
        "require": {"fixture/archive": "1.0.0", "fixture/git-status": "1.0.0",
                    "fixture/path-status": "1.0"},
        "repositories": [
            {"packagist.org": False},
            {"type": "path", "url": "local", "options": {"symlink": False}},
            {"type": "package", "package": [
                {"name": "fixture/archive", "version": "1.0.0",
                 "dist": {"type": "zip", "url": archive.as_uri()}},
                {"name": "fixture/git-status", "version": "1.0.0",
                 "source": {"type": "git", "url": remote.as_uri(), "reference": reference}},
            ]},
        ],
    }
    config = project / "composer.json"
    config.write_text(json.dumps(manifest))
    run([*official, "update", "--prefer-source", "--no-audit", *flags], project, env)
    vendor = project / "deps"
    checkout = vendor / "fixture/git-status"
    dist = vendor / "fixture/archive"
    path = vendor / "fixture/path-status"
    lock = project / "composer.lock"
    installed = vendor / "composer/installed.json"
    before = [file.read_bytes() for file in (config, lock, installed)]

    def compare(expected, *args):
        results = [subprocess.run([*command, "status", *args, "--no-ansi", *flags],
                                  cwd=project, env=env, capture_output=True, timeout=30)
                   for command in (official, native)]
        actual = [(result.returncode, result.stdout, result.stderr) for result in results]
        assert actual[0] == actual[1] and actual[0][0] == expected, (args, actual)

    compare(0)
    (checkout / "untracked.txt").write_text("ignored by status\n")
    (dist / ".empty").touch()
    compare(0, "-v")
    (checkout / "tracked.txt").write_text("edited\n")
    (dist / "edit.txt").write_text("changed!\n")
    (dist / "remove.txt").unlink()
    (dist / "added.txt").write_text("added\n")
    compare(1)
    compare(1, "--verbose")
    git(checkout, "checkout", "-q", "-B", "main")
    git(checkout, "commit", "-qam", "Unpushed change")
    shutil.rmtree(path)
    path.symlink_to(local, target_is_directory=True)
    compare(7)
    compare(7, "-v")
    compare(7, "-vv")
    assert [file.read_bytes() for file in (config, lock, installed)] == before
    print("Local status for Git, ZIP and path packages, verbose output and exit flags matched")


def verify(root, official, native, flags):
    class Handler(SimpleHTTPRequestHandler):
        def log_message(self, *args):
            pass

    with ThreadingHTTPServer(("127.0.0.1", 0), partial(Handler, directory=root)) as server:
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            verify_install(root, server.server_port, official, native, flags)
        finally:
            server.shutdown()
            thread.join()


def verify_install(root, port, official, native, flags):
    remote = root / "src"
    remote.mkdir()
    base_env = {key: value for key, value in os.environ.items()
                if not key.startswith("COMPOSER")}
    env = dict(base_env, COMPOSER_HOME=str(root / "home"),
               COMPOSER_CACHE_VCS_DIR=str(root / "vcs"),
               COMPOSER_ROOT_VERSION="1.0.0", COMPOSER_DISABLE_NETWORK="0")

    def git(*args, cwd=remote):
        return run(["git", *args], cwd, env)

    def commit(text):
        (remote / "Widget.php").write_text(text)
        git("add", "Widget.php")
        git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
            "-c", "commit.gpgsign=false", "commit", "-qm", "Fixture")
        git("update-server-info")
        return git("rev-parse", "HEAD")

    git("init", "-q")
    ref = commit("<?php namespace Fixture; class Widget {}")
    pkg = {"name": "fixture/source", "version": "1.0.0", "type": "library",
           "source": {"type": "git", "url": f"http://127.0.0.1:{port}/src/.git", "reference": ref},
           "autoload": {"psr-4": {"Fixture\\": ""}}}
    project = root / "project"
    project.mkdir()
    manifest = project / "composer.json"
    lock = project / "composer.lock"
    install = ["install", *flags]
    checkout = project / "vendor/fixture/source"
    zip_path = root / "test.zip"
    with zipfile.ZipFile(zip_path, "w") as archive:
        archive.writestr("package/Widget.php", (remote / "Widget.php").read_bytes())

    def generate(preference=None):
        config = {"cache-vcs-dir": str(root / "vcs"), "secure-http": False}
        if preference is not None:
            config["preferred-install"] = preference
        manifest.write_text(json.dumps({"name": "fixture/root", "require": {"fixture/source": pkg["version"]},
            "config": config,
            "repositories": [{"packagist.org": False}, {"type": "package", "package": pkg}]}))
        run(official + ["update", "--no-install", "--no-audit", *flags], project, env)
        return lock.read_bytes()

    def snapshot():
        versions = run(["php", "-r", "require 'vendor/autoload.php';"
            "echo json_encode([class_exists('Fixture\\\\Widget'),Composer\\InstalledVersions::getReference('fixture/source')]);"],
            project, env)
        inventory = json.loads((project / "vendor/composer/installed.json").read_text())
        return (inventory, versions, (checkout / "Widget.php").read_bytes())

    original = generate()
    run(official + install, project, env)
    baseline = snapshot()
    assert git("rev-parse", "HEAD", cwd=checkout) == ref
    shutil.rmtree(project / "vendor")
    offline = dict(env, COMPOSER_DISABLE_NETWORK="1")
    run(native + install, project, offline)
    assert snapshot() == baseline
    shutil.rmtree(project / "vendor")
    shutil.rmtree(env["COMPOSER_CACHE_VCS_DIR"])
    run(native + install + ["--download-only"], project, env)
    assert not (project / "vendor").exists()
    remote.rename(root / "offline")
    offline = dict(env, COMPOSER_DISABLE_NETWORK="1")
    run(native + install, project, offline)
    assert snapshot() == baseline
    assert git("rev-parse", "HEAD", cwd=checkout) == ref and not git("status", "--porcelain", cwd=checkout)
    run(official + install, project, offline)
    assert snapshot() == baseline and lock.read_bytes() == original
    shutil.rmtree(project / "vendor")
    run(official + install, project, offline)
    assert snapshot() == baseline
    (root / "offline").rename(remote)

    new = commit("<?php namespace Fixture; class Widget { public const V = 2; }")
    pkg["source"]["reference"] = new
    updated = generate()
    dirty = checkout / "local.txt"
    dirty.write_text("keep")
    index = checkout / ".git/index"
    before = index.stat().st_mtime_ns
    dry_run = install + ["--dry-run", "--no-ansi"]
    expected = run(official + dry_run, project, env, stderr=True)
    assert run(native + dry_run, project, env, stderr=True) == expected
    assert f"{ref[:7]} => 1.0.0 {new[:7]}" in expected
    assert index.stat().st_mtime_ns == before
    assert dirty.read_text() == "keep" and git("rev-parse", "HEAD", cwd=checkout) == ref
    run(native + install, project, env, success=False)
    assert dirty.read_text() == "keep" and git("rev-parse", "HEAD", cwd=checkout) == ref
    dirty.unlink()
    run(native + install, project, env)
    assert git("rev-parse", "HEAD", cwd=checkout) == new
    assert lock.read_bytes() == updated
    current = snapshot()
    shutil.rmtree(project / "vendor")
    run(native + install, project, offline)
    assert snapshot() == current

    pkg["source"]["reference"] = "f" * 40
    generate()
    run(native + install, project, env, success=False)
    assert snapshot() == current and git("rev-parse", "HEAD", cwd=checkout) == new
    pkg["source"]["reference"] = new
    pkg["dist"] = {"type": "zip", "url": zip_path.as_uri(), "reference": ref}
    generate()
    shutil.rmtree(project / "vendor")
    run(official + install + ["--prefer-source"], project, env)
    from_source = snapshot()
    shutil.rmtree(project / "vendor")
    run(official + install + ["--prefer-dist"], project, env)
    from_dist = snapshot()
    assert json.loads(from_source[1]) == [True, new]
    assert json.loads(from_dist[1]) == [True, ref]
    shutil.rmtree(project / "vendor")
    run(native + install + ["--prefer-source"], project, env)
    assert snapshot() == from_source
    assert git("rev-parse", "HEAD", cwd=checkout) == new
    run(native + install + ["--prefer-dist"], project, env)
    assert git("rev-parse", "HEAD", cwd=checkout) == new
    shutil.rmtree(project / "vendor")
    run(native + install + ["--prefer-dist"], project, env)
    assert not (checkout / ".git").exists()
    assert snapshot() == from_dist
    git("branch", "probe")
    git("update-server-info")
    for version, config, arguments, expected in [
        ("1.0.0", {"*": "dist", "FIXTURE/SOURCE": "source", "fixture/*": "dist"},
         [], "source"),
        ("1.0.0", {"fixture/*": "dist", "fixture/source": "source"}, [], "dist"),
        ("1.0.0", {"fixture/source": "source"}, ["--prefer-install", "dist"], "dist"),
        ("1.0.0", {"fixture/source": "source"}, ["--prefer-install=auto"], "source"),
        ("dev-probe", {"other/*": "source"}, [], "dist"),
        ("dev-probe", "dist", ["--prefer-install=auto"], "source"),
    ]:
        pkg["version"] = version
        generate(config)
        output = None
        for command in (official, native):
            shutil.rmtree(project / "vendor")
            run(command + install + arguments, project, env)
            actual = snapshot()
            assert actual[0]["packages"][0]["installation-source"] == expected, actual
            if output is None:
                output = actual
            else:
                assert actual == output

    for arguments in (["--prefer-install=invalid"], ["--prefer-install=dist", "--prefer-source"]):
        for command in (official, native):
            run(command + install + arguments, project, env, success=False)

    global_config = root / "home/config.json"
    for global_rule, project_rule, arguments, expected in [
        ("source", None, [], "source"),
        ("source", "dist", [], "dist"),
        ("source", {"fixture/source": "dist"}, [], "dist"),
        ({"fixture/*": "dist"}, {"fixture/source": "source"}, [], "dist"),
        ({"fixture/source": "source"}, "dist", [], "source"),
        ({"*": "dist", "fixture/source": "source", "fixture/*": "source"},
         {"fixture/source": "dist"}, [], "dist"),
        ({"fixture/source": "source"}, None, ["--prefer-install=auto"], "source"),
        ({"fixture/source": "source"}, None, ["--prefer-install=dist"], "dist"),
    ]:
        global_config.write_text(json.dumps({"config": {"preferred-install": global_rule}}))
        pkg["version"] = "1.0.0"
        generate(project_rule)
        for command in (official, native):
            shutil.rmtree(project / "vendor")
            run(command + install + arguments, project, env)
            assert snapshot()[0]["packages"][0]["installation-source"] == expected
    global_config.unlink()

    alternate = dict(env, HOME=str(root / "alternate"), XDG_CONFIG_HOME=str(root / "xdg"))
    del alternate["COMPOSER_HOME"]
    legacy = Path(alternate["HOME"]) / ".composer"
    xdg = Path(alternate["XDG_CONFIG_HOME"]) / "composer"
    legacy.mkdir(parents=True)
    xdg.mkdir(parents=True)
    for location, mode in ((legacy, "source"), (xdg, "dist")):
        (location / "config.json").write_text(json.dumps({"config": {"preferred-install": mode}}))
    generate()
    for expected in ("dist", "source"):
        for command in (official, native):
            shutil.rmtree(project / "vendor")
            run(command + install, project, alternate)
            assert snapshot()[0]["packages"][0]["installation-source"] == expected
        shutil.rmtree(xdg, ignore_errors=True)

    # An update keeps the installed source when both artifacts remain available.
    for command in (official, native):
        shutil.rmtree(project / "vendor")
        pkg["version"] = "1.0.0"
        generate()
        run(command + install + ["--prefer-install=source"], project, env)
        pkg["version"] = "1.1.0"
        generate()
        run(command + install + ["--prefer-install=dist"], project, env)
        assert snapshot()[0]["packages"][0]["installation-source"] == "source"

    valid_source = pkg["source"].copy()
    valid_dist = pkg["dist"].copy()
    pkg["source"]["url"] += "-missing"
    generate()
    fallback = None
    for index, command in enumerate((official, native)):
        shutil.rmtree(project / "vendor", ignore_errors=True)
        settings = dict(env, COMPOSER_CACHE_FILES_DIR=str(root / f"fallback-cache-{index}"))
        run(command + install + ["--prefer-source", "--download-only"], project, settings)
        assert not (project / "vendor").exists()
        saved_archive = zip_path.with_suffix(".saved")
        zip_path.rename(saved_archive)
        try:
            run(command + install + ["--prefer-source"], project, settings)
        finally:
            saved_archive.rename(zip_path)
        actual = snapshot()
        assert actual[0]["packages"][0]["installation-source"] == "dist"
        assert json.loads(actual[1]) == [True, ref]
        if fallback is None:
            fallback = actual
        else:
            assert actual == fallback

    for broken_source, broken_dist, preference, settings in [
        (dict(valid_source, url=valid_source["url"] + "-uncached"), valid_dist,
         "--prefer-source", offline),
        (dict(valid_source, reference="f" * 40), valid_dist, "--prefer-source", env),
        (valid_source, dict(valid_dist, url=(root / "missing.zip").as_uri()),
         "--prefer-dist", env),
    ]:
        pkg["source"], pkg["dist"] = broken_source, broken_dist
        generate()
        for command in (official, native):
            shutil.rmtree(project / "vendor", ignore_errors=True)
            run(command + install + [preference], project, settings, success=False)
            if command == native:
                assert not checkout.exists()

    print("Composer 2.11.2 source checkout, inventory/autoload, offline cache handoff, update, dirty/failed transaction and preference passed")


if __name__ == "__main__":
    main()
