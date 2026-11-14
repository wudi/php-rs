#!/usr/bin/env python3
"""Exercise a locked Composer plugin and a root script offline."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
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
            "require": {"composer-plugin-api": "^2.0"},
            "extra": {"class": "Fixture\\Plugin"},
            "autoload": {"psr-4": {"Fixture\\": "src/"}},
        }
        manifest = {
            "name": "fixture/project",
            "require": {"fixture/plugin": "1.0.0"},
            "repositories": [{"packagist.org": False}, {"type": "package", "package": package}],
            "config": {"allow-plugins": {"fixture/plugin": True}},
            "scripts": {"post-install-cmd": "@php record.php"},
        }
        project = root / "project"
        project.mkdir()
        env.update(COMPOSER_HOME=str(root / "home"), COMPOSER_CACHE_DIR=str(root / "cache"),
                   XDG_CACHE_HOME=str(root / "runtime"))
        (project / "composer.json").write_text(json.dumps(manifest))
        (project / "record.php").write_text(
            '<?php require __DIR__ . "/vendor/autoload.php";'
            'if (!class_exists("Composer\\InstalledVersions")) exit(1);'
            'file_put_contents("events.log", "script\\n", FILE_APPEND);'
        )
        official = [args.php, phar]
        subprocess.run([*official, "update", "--no-install", "--no-scripts", "--no-audit", *flags],
                       cwd=project, env=env, check=True)
        lock = (project / "composer.lock").read_bytes()
        expected = None
        commands = [
            ("official", official, args.php),
            ("system", [binary, "composer"], args.php),
            ("vm", [binary, "composer"], binary),
        ]
        for label, command, runtime in commands:
            env["PHP_RS_COMPOSER_PHP"] = runtime
            result = subprocess.run([*command, "install", *flags], cwd=project, env=env,
                                    stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
            if result.returncode:
                raise SystemExit(f"{label}: {result.stdout.decode(errors='replace')}")
            assert (project / "events.log").read_bytes() == b"activate\nscript\n", label
            assert (project / "composer.lock").read_bytes() == lock, label
            actual = snapshot(project / "vendor")
            if expected is None:
                expected = actual
            assert actual == expected, label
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


if __name__ == "__main__":
    main()
