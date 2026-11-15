#!/usr/bin/env python3
"""Compare optimized and authoritative locked installs with Composer 2.11.2."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import zipfile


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


def psr_warnings(result):
    return [line for line in result.stderr.splitlines() if b"does not comply with psr-" in line]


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
    archive = root / "dependency.zip"
    with zipfile.ZipFile(archive, "w") as output:
        output.writestr("dependency/src/Misnamed.php", "<?php namespace Vendor; class Wrong {}")
    package = {
        "name": "fixture/dependency",
        "version": "1.0.0",
        "dist": {"type": "zip", "url": archive.as_uri()},
        "autoload": {"psr-4": {"Vendor\\": "src/"}},
    }
    manifest = {
        "name": "fixture/optimized",
        "autoload": {
            "psr-4": {"Fixture\\": "src/", "Fixture\\Nested\\": "nested/"},
            "psr-0": {"Legacy_": "legacy/"},
            "classmap": ["explicit/Arbitrary.php", "explicit/"],
            "exclude-from-classmap": ["/src/Excluded/"],
        },
        "autoload-dev": {"psr-4": {"Dev\\": "dev/"}},
        "require": {"fixture/dependency": "1.0.0"},
        "require-dev": {"fixture/development": "1.0.0"},
        "repositories": [{"packagist.org": False}, {"type": "package", "package": [
            package,
            dict(package, name="fixture/development", autoload={"psr-4": {"DepDev\\": "dev/"}}),
        ]}],
        "scripts": {
            "pre-autoload-dump": "@php hook.php pre",
            "post-autoload-dump": "@php hook.php post-autoload",
            "post-install-cmd": "@php hook.php post-install",
        },
    }
    fixture = {
        "src/Foo.php": "<?php namespace Fixture; class Foo {}",
        "src/Alias.php": "<?php namespace Another; class Alias {}",
        "src/Mixed.php": "<?php namespace Fixture; class Mixed {} class Extra {}",
        "src/Misnamed.php": "<?php namespace Fixture; class Wrong {}",
        "src/Excluded/Hidden.php": "<?php namespace Fixture\\Excluded; class Hidden {}",
        "nested/Foo.php": "<?php namespace Fixture\\Nested; class Foo {}",
        "legacy/Legacy/Deep/Item.php": "<?php class Legacy_Deep_Item {}",
        "legacy/Legacy/Bad.php": "<?php class Legacy_Wrong {}",
        "hook.php": '<?php file_put_contents("hooks.log", $argv[1].PHP_EOL, FILE_APPEND);',
        "explicit/Arbitrary.php": "<?php namespace Explicit; class Arbitrary {}",
        "dev/Probe.php": "<?php namespace Dev; class Probe {}",
    }
    fixture["explicit/Declarations.php"] = r"""
<section>class HtmlDecoy {}</section>
<?php
namespace Scan\One {
    // class CommentDecoy {}
    /* interface BlockDecoy {} */
    $quoted = "class StringDecoy {}";
    $text = <<<'TEXT'
trait NowdocDecoy {}
TEXT;
    $more = <<<TEXT
interface HeredocDecoy {}
TEXT;
    $command = `echo class ${quoted}`;
    if (false) { class Conditional {} }
    interface Contract {}
    trait Behavior {}
    enum Choice: string { case One = 'one'; }
    readonly class Frozen {}
    $anonymous = new class implements Contract {};
    $reference = Conditional::class;
}
namespace {
    class GlobalDeclaration {}
}
namespace Scan\Two {
    class NonAscii_é {}
}
"""
    projects = []
    for name, command in (("official", official), ("native", native)):
        project = root / name
        project.mkdir()
        for name, content in fixture.items():
            path = project / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(content)
        (project / "explicit" / "ZAlias.php").symlink_to("Arbitrary.php")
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
        warnings = []
        for project, command in projects:
            (project / "composer.json").write_text(json.dumps(dict(manifest, config=config)))
            if not (project / "composer.lock").exists():
                run([*official, "update", "--no-install", "--no-audit", *flags], project)
            result = run([*command, "install", *flags, *options], project)
            assert b"Ambiguous class resolution" not in result.stderr, result.stderr
            warnings.append(psr_warnings(result))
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
        assert warnings[0] == warnings[1], (options, warnings)
        assert len(warnings[1]) == (2 if optimized else 0), warnings
        assert (b"Legacy_Deep_Item" in maps[1]) == optimized
        assert (b"Another" in maps[1]) == optimized
        for name in (b"Conditional", b"Contract", b"Behavior", b"Choice", b"Frozen",
                     b"GlobalDeclaration", "NonAscii_é".encode()):
            assert name in maps[1], name
        assert b"Decoy" not in maps[1]

    for config, options, expected in [
        ({}, ["-o", "--strict-psr-autoloader"], 6),
        ({"classmap-authoritative": True, "strict-psr-autoloader": True}, [], 6),
        ({}, ["-o", "--strict-psr-autoloader", "--no-autoloader"], 0),
        ({}, ["-o", "--strict-psr-autoloader", "--dry-run"], 0),
        ({}, ["--strict-psr-autoloader"], 1),
    ]:
        compared = []
        for project, command in projects:
            if not config and expected == 6:
                shutil.rmtree(project / "vendor")
            (project / "composer.json").write_text(json.dumps(dict(manifest, config=config)))
            log = project / "hooks.log"
            log.unlink(missing_ok=True)
            result = run([*command, "install", "--no-plugins", "--no-interaction",
                          *options], project, expected)
            compared.append(psr_warnings(result))
            if expected == 6:
                assert log.read_text().splitlines() == ["pre", "post-autoload"]
                assert (project / "vendor/composer/autoload_classmap.php").is_file()
                assert (project / "vendor/fixture/dependency/src/Misnamed.php").is_file()
            elif "--no-autoloader" in options:
                assert log.read_text().splitlines() == ["post-install"]
            else:
                assert not log.exists()
        assert compared[0] == compared[1], (options, compared)
        assert len(compared[1]) == (2 if expected == 6 else 0), compared

    # A dependency's invalid PSR classes never turn the root's strict check red.
    for project, command in projects:
        (project / "src/Misnamed.php").unlink()
        (project / "legacy/Legacy/Bad.php").unlink()
        run([*command, "install", *flags, "-o", "--strict-psr-autoloader"], project)

    apcu_autoload(php, projects, run)
    dump_autoload(root, official, native, projects, run)
    ambiguous_autoload(root, php, official, native, run)

    fresh = root / "invalid-option"
    fresh.mkdir()
    for command in (official, native):
        error = run([*command, "install", "--no-install", *flags], fresh, expected=1)
        assert b"composer update --no-install" in error.stderr
        assert not list(fresh.iterdir())
    print("Optimized and authoritative maps, loader behavior and reset matched Composer 2.11.2")


def apcu_autoload(php, projects, run):
    def probe(project):
        source = r"""
namespace Composer\Autoload {
    function function_exists($name) {
        return $name === 'apcu_fetch' || \function_exists($name);
    }
    function ini_get($name) {
        return $name === 'apc.enabled' ? '1' : \ini_get($name);
    }
    function apcu_fetch($key, &$hit) {
        $hit = array_key_exists($key, $GLOBALS['cache']);
        return $GLOBALS['cache'][$key] ?? false;
    }
    function apcu_add($key, $value) {
        $GLOBALS['cache'][$key] = $value;
    }
}
namespace {
    $GLOBALS['cache'] = [];
    $loader = require 'vendor/autoload.php';
    $found = $loader->findFile('Fixture\Foo');
    $missing = $loader->findFile('Fixture\Missing');
    echo json_encode([$loader->getApcuPrefix(), array_keys($GLOBALS['cache']),
        basename($found), $missing]);
}
"""
        return json.loads(run([php, "-r", source], project).stdout)

    prefix = "fixture'with\\slashes:"
    flags = ["--no-plugins", "--no-scripts", "--no-interaction"]
    for project, command in projects:
        for action, args, expected in [
            ("install", ["--apcu-autoloader-prefix", prefix], prefix),
            ("dump-autoload", [f"--apcu-prefix={prefix}"], prefix),
            ("dump-autoload", ["--apcu-prefix="], ""),
            ("install", [], None),
        ]:
            run([*command, action, *flags, *args], project)
            actual, keys, found, missing = probe(project)
            assert actual == expected
            assert found == "Foo.php" and missing is False
            assert keys == ([] if expected is None else [
                expected + r"Fixture\Foo", expected + r"Fixture\Missing"])
            disabled = run([php, "-d", "apc.enabled=0", "-r",
                            "echo json_encode((require 'vendor/autoload.php')->getApcuPrefix());"],
                           project)
            assert disabled.stdout == b"null"

        def random_prefix():
            result = probe(project)[0]
            assert len(result) == 20 and all(char in "0123456789abcdef" for char in result)
            return result

        run([*command, "dump-autoload", *flags, "--apcu"], project)
        first = random_prefix()
        manifest_path = project / "composer.json"
        manifest = json.loads(manifest_path.read_bytes())
        manifest["config"]["apcu-autoloader"] = True
        manifest_path.write_text(json.dumps(manifest))
        run([*command, "install", *flags], project)
        assert random_prefix() != first
        del manifest["config"]["apcu-autoloader"]
        manifest_path.write_text(json.dumps(manifest))
        run([*command, "dump-autoload", *flags], project)
        assert probe(project)[0] is None

    print("APCu prefix, positive and negative cache keys, disabled APCu and reset matched Composer 2.11.2")


def dump_autoload(root, official, native, projects, run):
    files = ("autoload_psr4.php", "autoload_namespaces.php", "autoload_classmap.php",
             "ClassLoader.php")
    original_inventory = {}
    for project, _ in projects:
        (project / "composer.lock").unlink()
        original_inventory[project] = (project / "vendor/composer/installed.json").read_bytes()
        (project / "src/NewClass.php").write_text("<?php namespace Fixture; class NewClass {}")

    for args, includes_dev in [
        ([], True), (["-o"], True), (["-a", "--no-dev"], False), (["--dev"], True),
    ]:
        snapshots = []
        for project, command in projects:
            result = run([*command, "dumpautoload", "--no-plugins", "--no-scripts",
                          "--no-ansi", *args], project)
            generated = project / "vendor/composer"
            maps = [(generated / name).read_bytes() for name in files]
            assert (b"DepDev" in maps[0]) == includes_dev
            assert (b"NewClass" in maps[2]) == ("-o" in args or "-a" in args)
            assert (generated / "installed.json").read_bytes() == original_inventory[project]
            assert not (project / "composer.lock").exists()
            snapshots.append((maps, result.stdout))
        assert snapshots[0] == snapshots[1]

    for project, command in projects:
        hook = project / "hooks.log"
        hook.unlink(missing_ok=True)
        generated = project / "vendor/composer/autoload_classmap.php"
        original = generated.read_bytes()
        result = run([*command, "dump-autoload", "--no-plugins", "--dry-run", "-a"], project)
        assert b"containing" in result.stdout
        assert generated.read_bytes() == original
        assert hook.read_text().splitlines() == ["pre"]

        invalid = project / "src/Misnamed.php"
        invalid.write_text("<?php namespace Fixture; class Wrong {}")
        hook.unlink()
        result = run([*command, "dump-autoload", "--no-plugins", "-o", "--strict-psr"],
                     project, expected=1)
        assert len(psr_warnings(result)) == 1
        assert hook.read_text().splitlines() == ["pre", "post-autoload"]

        shutil.rmtree(project / "vendor/fixture/dependency")
        run([*command, "dump-autoload", "--no-plugins", "--no-scripts"], project)
        assert b"fixture/dependency" not in (project / "vendor/composer/autoload_psr4.php").read_bytes()
        assert (project / "vendor/composer/installed.json").read_bytes() == original_inventory[project]

    for name, command in [("empty-official", official), ("empty-native", native)]:
        project = root / name
        project.mkdir()
        (project / "composer.json").write_text(json.dumps({"name": "fixture/empty",
            "config": {"vendor-dir": "build/vendor"}, "repositories": [{"packagist.org": False}]}))
        run([*command, "dump-autoload", "--no-plugins", "-d", str(project)], root)
        assert (project / "build/vendor/autoload.php").is_file()
        assert not (project / "composer.lock").exists()

    print("Standalone autoload rebuilds, dev selection, dry run and errors matched Composer 2.11.2")


def ambiguous_autoload(root, php, official, native, run):
    project = (root / "ambiguous").resolve()
    project.mkdir()
    sources = {
        "primary/First.php": "<?php class Collision { public const ID = 1; }",
        "second/Other.php": "<?php class Collision { public const ID = 2; }",
        "third/Other.php": "<?php class Collision { public const ID = 3; }",
        "tests/Ignore.php": "<?php class Collision { public const ID = 4; }",
        "CaseDir/One.php": "<?php class One {}",
        "casedir/Two.php": "<?php class Two {}",
        "src/Misnamed.php": "<?php namespace Fixture; class Wrong {}",
    }
    for name, content in sources.items():
        path = project / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content)
    manifest = {"name": "fixture/ambiguities", "repositories": [{"packagist.org": False}],
                "autoload": {"psr-4": {"Fixture\\": "src/"}}}
    pathname = project / "composer.json"
    common = ["dump-autoload", "--no-scripts", "--no-plugins", "--no-ansi"]

    for paths, args, status, warning in [
        (["primary", "second", "third", "tests"], [], 0, b"found 3x"),
        (["primary", "second", "third", "tests"], ["-o", "--strict-ambiguous"], 2, b"found 4x"),
        (["primary", "tests"], ["-a"], 0, None),
        (["primary", "tests"], ["-a", "--strict-ambiguous"], 2, b"found in both"),
        (["CaseDir/One.php", "casedir/Two.php"], ["-o", "--strict-ambiguous"], 2, b"Ambiguous path casing"),
        (["primary", "second"], ["-o", "--strict-ambiguous", "--strict-psr"], 1, b"found in both"),
        (["primary", "second"], ["--strict-ambiguous"], 1, None),
    ]:
        manifest["autoload"]["classmap"] = paths
        pathname.write_text(json.dumps(manifest))
        outputs = []
        for command in (official, native):
            result = run([*command, *common, *args], project, expected=status)
            warnings = [line for line in result.stderr.splitlines()
                        if line.startswith((b"Warning: Ambiguous", b"To resolve ambiguity"))]
            outputs.append(warnings)
            if warning:
                assert any(warning in line for line in warnings), warnings
            else:
                assert not warnings, warnings
            if "primary" in paths and ("-o" in args or "-a" in args or not args):
                output = run([php, "-r", "require 'vendor/autoload.php'; echo Collision::ID;"], project)
                assert output.stdout == b"1"
        assert outputs[0] == outputs[1], outputs

    # --dry-run reports strict ambiguities and leaves the previous map intact.
    file = project / "vendor/composer/autoload_classmap.php"
    before = file.read_bytes()
    run([*native, *common, "-o", "--strict-ambiguous", "--dry-run"], project, expected=2)
    assert file.read_bytes() == before
    print("Class ambiguity, path casing, first mapping and strict exits matched Composer 2.11.2")


if __name__ == "__main__":
    main()
