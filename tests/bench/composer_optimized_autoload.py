#!/usr/bin/env python3
"""Compare optimized and authoritative locked installs with Composer 2.11.2."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("phar", type=Path)
    parser.add_argument("--php", default=shutil.which("php"))
    parser.add_argument("--php-rs", type=Path, default=Path("target/release/php-rs"))
    args = parser.parse_args()
    official = [args.php, str(args.phar.resolve(strict=True))]
    native = [str(args.php_rs.resolve(strict=True)), "composer"]
    with tempfile.TemporaryDirectory(prefix="composer-optimize-") as tmp:
        verify(Path(tmp), args.php, official, native)


def verify(root, php, official, native):
    env = {key: value for key, value in os.environ.items() if not key.startswith("COMPOSER")}
    env.update(COMPOSER_HOME=str(root / "home"), COMPOSER_DISABLE_NETWORK="1",
               COMPOSER_ROOT_VERSION="1.0.0")
    flags = ["--no-scripts", "--no-plugins", "--no-interaction"]

    def run(command, cwd, expected=0):
        result = subprocess.run(command, cwd=cwd, env=env, capture_output=True)
        assert result.returncode == expected, (command, result.stdout, result.stderr)
        return result

    assert b"Composer version 2.11.2 " in run([*official, "--version"], root).stdout
    manifest = {
        "name": "fixture/optimized",
        "autoload": {
            "psr-4": {"Fixture\\": "src/", "Fixture\\Nested\\": "nested/"},
            "psr-0": {"Legacy_": "legacy/"},
            "classmap": ["explicit/"],
            "exclude-from-classmap": ["/src/Excluded/"],
        },
        "autoload-dev": {"psr-4": {"Dev\\": "dev/"}},
        "repositories": [{"packagist.org": False}],
    }
    fixture = {
        "src/Foo.php": "<?php namespace Fixture; class Foo {}",
        "src/Misnamed.php": "<?php namespace Fixture; class Wrong {}",
        "src/Excluded/Hidden.php": "<?php namespace Fixture\\Excluded; class Hidden {}",
        "nested/Foo.php": "<?php namespace Fixture\\Nested; class Foo {}",
        "legacy/Legacy/Deep/Item.php": "<?php class Legacy_Deep_Item {}",
        "explicit/Arbitrary.php": "<?php namespace Explicit; class Arbitrary {}",
        "dev/Probe.php": "<?php namespace Dev; class Probe {}",
    }
    projects = []
    for name, command in (("official", official), ("native", native)):
        project = root / name
        project.mkdir()
        for name, content in fixture.items():
            path = project / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(content)
        projects.append((project, command))

    for config, options, optimized, authoritative in [
        ({}, [], False, False),
        ({}, ["-o"], True, False),
        ({}, ["-a"], True, True),
        ({"classmap-authoritative": True}, ["--no-dev"], True, True),
        ({"optimize-autoloader": True}, [], True, False),
        ({}, [], False, False),
    ]:
        maps = []
        for project, command in projects:
            (project / "composer.json").write_text(json.dumps(dict(manifest, config=config)))
            if not (project / "composer.lock").exists():
                run([*official, "update", "--no-install", "--no-audit", *flags], project)
            run([*command, "install", *flags, *options], project)
            maps.append((project / "vendor/composer/autoload_classmap.php").read_bytes())
            probe = r"""
$loader = require 'vendor/autoload.php';
echo json_encode([
    $loader->isClassMapAuthoritative(),
    class_exists('Fixture\Foo'),
    class_exists('Fixture\Excluded\Hidden'),
    class_exists('Fixture\Wrong'),
    class_exists('Fixture\Nested\Foo'),
    class_exists('Legacy_Deep_Item'),
    class_exists('Explicit\Arbitrary'),
    class_exists('Dev\Probe'),
]);
"""
            assert json.loads(run([php, "-r", probe], project).stdout) == [
                authoritative, True, not authoritative, False, True, True, True,
                "--no-dev" not in options,
            ]
        assert maps[0] == maps[1], (options, maps)
        assert (b"Legacy_Deep_Item" in maps[1]) == optimized

    fresh = root / "invalid-option"
    fresh.mkdir()
    for command in (official, native):
        error = run([*command, "install", "--no-install", *flags], fresh, expected=1)
        assert b"composer update --no-install" in error.stderr
        assert not list(fresh.iterdir())
    print("Optimized and authoritative maps, loader behavior and reset matched Composer 2.11.2")


if __name__ == "__main__":
    main()
