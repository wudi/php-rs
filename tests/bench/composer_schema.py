#!/usr/bin/env python3
"""Check that native validation of Composer manifests never accepts a rejected input."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile


VALUES = (
    None, False, True, 0, 1, -1, 1.0, 1.5, 2**63 - 1, 2**63,
    "", "0", "1", "false", "true", "null", "ignore", "fail", "report",
    "pkg/home", "https://example.com", "http://", "a@example.org",
    [], [None], ["pkg/home"], {}, {"0": None},
)
UNIONS = ("oneOf", "anyOf", "allOf")

BOOT = r"""
Phar::loadPhar($argv[1], 'composer.phar');
require 'phar://composer.phar/src/bootstrap.php';
$schema = file_get_contents(Composer\Json\JsonFile::COMPOSER_SCHEMA_PATH);
"""
CHECK = r"""
$native = function_exists('php_rs_composer_validate_manifest');
if ($native !== ($argv[2] === 'native')) exit(1);
for ($index = 0; ($line = fgets(STDIN)) !== false; $index++) {
    if ($native) {
        $valid = php_rs_composer_validate_manifest($line, $schema);
    } else {
        try {
            $valid = Composer\Json\JsonFile::validateJsonSchema(
                'probe', json_decode($line, false, 512, JSON_THROW_ON_ERROR),
                Composer\Json\JsonFile::LAX_SCHEMA
            );
        } catch (Throwable $error) {
            $valid = false;
        }
    }
    if ($valid) echo $index, PHP_EOL;
}
"""

def check_runtime_limits(vm, phar, env, native_env):
    code = BOOT + r"""
$file = new Composer\Json\JsonFile($argv[2]);
try {
    var_dump($file->validateSchema(Composer\Json\JsonFile::LAX_SCHEMA));
} catch (Throwable $error) {
    echo get_class($error), ": ", $error->getMessage(), PHP_EOL;
}
echo preg_last_error(), PHP_EOL;
"""
    with tempfile.TemporaryDirectory(prefix="composer-schema-") as directory:
        manifest = Path(directory) / "composer.json"
        manifest.write_text('{"name":"fixture/package"}')
        for settings in (["-d", "pcre.jit=0", "-d", "pcre.backtrack_limit=1"],
                         ["-d", "disable_functions=preg_replace"]):
            command = [vm, *settings, "-r", code, phar, manifest]
            expected = subprocess.run(command, env=env, capture_output=True, timeout=30)
            actual = subprocess.run(command, env=native_env, capture_output=True, timeout=30)
            assert (actual.returncode, actual.stdout, actual.stderr) == (
                expected.returncode, expected.stdout, expected.stderr), settings
    print("Manifest validation fallback matched under PCRE limits and disabled functions")


CHECK_NAMES = r"""
while (($line = fgets(STDIN)) !== false) {
    $name = json_decode($line, false, 512, JSON_THROW_ON_ERROR);
    foreach ([false, true] as $isLink) {
        preg_match('//u', "\xff");
        try {
            $result = Composer\Package\Loader\ValidatingArrayLoader::hasPackageNamingError($name, $isLink);
        } catch (Throwable $error) {
            $result = [get_class($error), $error->getMessage()];
        }
        echo json_encode([$result, preg_last_error()]), PHP_EOL;
    }
}
"""

CHECK_METADATA = r"""
$loader = new Composer\Package\Loader\ValidatingArrayLoader(new Composer\Package\Loader\ArrayLoader());
$dumper = new Composer\Package\Dumper\ArrayDumper();
while (($line = fgets(STDIN)) !== false) {
    $config = json_decode($line, true, 512, JSON_THROW_ON_ERROR);
    try {
        $result = $dumper->dump($loader->load($config));
    } catch (Throwable $error) {
        $result = [get_class($error), $error->getMessage()];
    }
    echo json_encode([$result, $loader->getErrors(), $loader->getWarnings(), preg_last_error()]), PHP_EOL;
}
"""

CHECK_EXPANSION = r"""
while (($line = fgets(STDIN)) !== false) {
    $versions = json_decode($line, true, 512, JSON_THROW_ON_ERROR);
    echo json_encode(Composer\MetadataMinifier\MetadataMinifier::expand($versions)), PHP_EOL;
}
"""

CHECK_STABILITY = r"""
while (($line = fgets(STDIN)) !== false) {
    $version = json_decode($line, true, 512, JSON_THROW_ON_ERROR);
    preg_match('//u', "\xff");
    echo json_encode([Composer\Semver\VersionParser::parseStability($version), preg_last_error()]), PHP_EOL;
}
"""

CHECK_BRANCH_ALIASES = r"""
$loader = new Composer\Package\Loader\ArrayLoader();
while (($line = fgets(STDIN)) !== false) {
    $config = json_decode($line, true, 512, JSON_THROW_ON_ERROR);
    preg_match('//u', "\xff");
    try {
        $result = $loader->getBranchAlias($config);
    } catch (Throwable $error) {
        $result = [get_class($error), $error->getMessage()];
    }
    echo json_encode([$result, preg_last_error()]), PHP_EOL;
}
"""


def check_branch_aliases(php, vm, phar, env, native_env):
    cases = [{}]
    for version in ("", "1.2.3", "1.2.3-beta1", "1.2.3-dev", "2.x-dev",
                    "dev-main", "DEV-main", "dev-feature/x", "version\0name",
                    1, False, None, [], {"value": "invalid"}):
        cases += [{"version": version}, {"version": version, "default-branch": True}]
        if isinstance(version, str):
            cases += [{"version": version, "extra": {"branch-alias": {version: alias}}}
                      for alias in ("2.0.x-dev", "9999999-dev", "2.0")]
    data = ("\n".join(map(json.dumps, cases)) + "\n").encode()

    def aliases(binary, case_env):
        return subprocess.check_output([binary, "-r", BOOT + CHECK_BRANCH_ALIASES, phar],
                                       input=data, env=case_env, timeout=30)

    assert aliases(vm, native_env) == aliases(php, env)
    override = BOOT + r"""
eval('namespace Composer\Package\Loader; function strpos($version, $needle) { return 0; }');
$loader = new Composer\Package\Loader\ArrayLoader();
echo json_encode($loader->getBranchAlias(['version' => 'example', 'default-branch' => true])), PHP_EOL;
"""
    expected_override = subprocess.check_output([php, "-r", override, phar], env=env, timeout=30)
    actual_override = subprocess.check_output([vm, "-r", override, phar], env=native_env, timeout=30)
    assert actual_override == expected_override
    print(f"{len(cases)} branch-alias results, diagnostics, and PCRE statuses matched")


def check_version_stability(php, vm, phar, env, native_env):
    versions = [None, False, 0, 1, 1.2, ""]
    for prefix in ("", "v", "dev-", "DEV-", " ", "０"):
        for core in ("0", "01.2", "1.2.3.4", "1..2", ".1", "1.", "99999.99999", "1" * 256):
            for suffix in ("", "-dev", "-beta2", "-alpha", "-rc1", "-stable", "+build", "#hash", "\n"):
                versions.append(prefix + core + suffix)
    data = ("\n".join(map(json.dumps, versions)) + "\n").encode()

    def stability(binary, settings, case_env):
        return subprocess.check_output([binary, *settings, "-r", BOOT + CHECK_STABILITY, phar],
                                       input=data, env=case_env, timeout=30)

    assert stability(vm, [], native_env) == stability(php, [], env)
    limited = ["-d", "pcre.jit=0", "-d", "pcre.backtrack_limit=1"]
    assert stability(vm, limited, native_env) == stability(vm, limited, env)
    override = BOOT + r"""
eval('namespace Composer\Semver; function strpos($version, $needle) { return 0; }');
echo Composer\Semver\VersionParser::parseStability('1.2.3'), PHP_EOL;
"""
    expected = subprocess.check_output([php, "-r", override, phar], env=env, timeout=30)
    assert subprocess.check_output([vm, "-r", override, phar], env=native_env, timeout=30) == expected
    print(f"{len(versions)} version stability results and PCRE statuses matched")


def check_metadata_expansion(php, vm, phar, env, native_env):
    rows = [{}, {"version": "1.0", "type": "library", "require": {"php": "^8"}},
            {"version": "2.0", "type": "__unset"}, {"version": "__unset", "require": "__unset"},
            {"license": "__unset"}, {"0": "numeric", "-1": None, "01": False},
            {"01": "__unset", "0": [], "license": ["MIT"]}]
    cases = [[]]
    for first in rows:
        for second in rows:
            for last in rows:
                cases.append([first, second, last])
    data = ("\n".join(map(json.dumps, cases)) + "\n").encode()
    expected = subprocess.check_output([php, "-r", BOOT + CHECK_EXPANSION, phar],
                                       input=data, env=env, timeout=30)
    actual = subprocess.check_output([vm, "-r", BOOT + CHECK_EXPANSION, phar],
                                     input=data, env=native_env, timeout=30)
    assert actual == expected
    reference_case = r"""
$value = 'original';
$versions = [['field' => &$value], ['field' => 'updated']];
$result = Composer\MetadataMinifier\MetadataMinifier::expand($versions);
$value = 'after expansion';
echo json_encode([$versions, $result]), PHP_EOL;
"""
    expected_reference = subprocess.check_output([php, "-r", BOOT + reference_case, phar],
                                                 env=env, timeout=30)
    actual_reference = subprocess.check_output([vm, "-r", BOOT + reference_case, phar],
                                               env=native_env, timeout=30)
    assert actual_reference == expected_reference
    print(f"{len(cases)} minified metadata expansions matched, including a reference fallback")


def check_package_metadata(php, vm, phar, env, native_env):
    base = {"name": "fixture/package", "version": "1.0.0", "type": "metapackage"}
    cases = [base]
    for kind in ("metapackage", "library", "plugin", None):
        for field in ("require", "require-dev", "conflict", "replace", "provide"):
            for links in (None, False, [], {"other/package": "^1.2"}, {"other/package": ">2 <1"},
                          {"Fixture/example": "self.version"}, {"fixture/package": "*"}):
                cases.append(base | {"type": kind, field: links})
    for field in ("bin", "description", "authors", "funding", "extra", "autoload", "source", "dist"):
        for value in (None, [], "invalid", {"example": True}):
            cases.append(base | {field: value})
    payload = ("\n".join(map(json.dumps, cases)) + "\n").encode()

    def diagnostics(binary, case_env):
        return subprocess.check_output([binary, "-r", BOOT + CHECK_METADATA, phar],
                                       input=payload, env=case_env, timeout=30)

    assert diagnostics(vm, native_env) == diagnostics(php, env)
    print(f"{len(cases)} package-metadata results and diagnostics matched")


def check_package_names(php, vm, phar, env, native_env):
    components = ["", "a", "1", "one", "with-dash", "with--dash", "with---dash",
                  "under_score", "dotted.name", "my.json", "Upper", "-front",
                  "trailing-", "double__underscore", "double..dot", "spacing pays",
                  "with\nnewline", "trailing.JSON", "a\0b", "ä", "nul", "con", "prn", "aux"]
    components.extend(f"{prefix}{number}" for prefix in ("com", "lpt") for number in range(11))
    names = components + [f"{vendor}/{name}" for vendor in components for name in components]
    names += ["a/b/c", "/a/b", "a/b/", "php", "php-64bit", "ext-json", "lib-curl",
              "composer-plugin-api", "composer-runtime-api", "hhvm", "a" * 480 + "/b"]
    data = ("\n".join(map(json.dumps, names)) + "\n").encode()

    def diagnostics(binary, settings, case_env):
        return subprocess.check_output([binary, *settings, "-r", BOOT + CHECK_NAMES, phar],
                                       input=data, env=case_env, timeout=30)

    expected = diagnostics(php, [], env)
    assert diagnostics(vm, [], native_env) == expected
    for settings in (["-d", "pcre.backtrack_limit=5"],
                     ["-d", "pcre.backtrack_limit=4294967301"],
                     ["-d", "pcre.jit=0", "-d", "pcre.recursion_limit=5"]):
        assert diagnostics(vm, settings, native_env) == diagnostics(vm, settings, env)
    print(f"{len(names) * 2} package-name diagnostics matched, including constrained PCRE fallbacks")


def corpus(schema):
    manifests = {}

    def dereference(node):
        ref = node.get("$ref")
        return schema["definitions"][ref.rsplit("/", 1)[-1]] if ref else node

    def seed(node, key, depth=0):
        if not isinstance(node, dict) or depth > 10:
            return None
        node = dereference(node)
        if node.get("enum"):
            return node["enum"][0]
        for keyword in UNIONS:
            if node.get(keyword):
                return seed(node[keyword][0], key, depth + 1)
        kind = node.get("type", "object" if "properties" in node else "string")
        if isinstance(kind, list):
            kind = kind[0]
        if kind == "object":
            return {
                name: seed(node.get("properties", {}).get(name, {}), name, depth + 1)
                for name in node.get("required", [])
            }
        if kind == "array":
            return [seed(node.get("items", {}), key, depth + 1)] * node.get("minItems", 0)
        if kind in ("integer", "number"):
            return node.get("minimum", 0)
        if kind == "boolean":
            return False
        if kind == "null":
            return None
        if node.get("format") == "uri":
            return "https://example.com"
        if node.get("format") == "email":
            return "test@example.com"
        return {"url": "https://example.com", "name": "pkg/name", "version": "1.0.0"}.get(key, "sample")

    def visit(node, wrap, key="", depth=0, refs=()):
        if not isinstance(node, dict) or depth > 13:
            return
        ref = node.get("$ref")
        if ref in refs:
            return
        if ref:
            refs = (*refs, ref)
            node = dereference(node)
        if depth:
            for value in (*VALUES, seed(node, key), *node.get("enum", [])):
                text = json.dumps(wrap(value), separators=(",", ":"))
                manifests[text] = None
        for keyword in UNIONS:
            for child in node.get(keyword, []):
                visit(child, wrap, key, depth + 1, refs)
        parent = seed(node, key)
        parent = parent if isinstance(parent, dict) else {}
        for name, child in node.get("properties", {}).items():
            visit(child, lambda value, name=name: wrap({**parent, name: value}),
                  name, depth + 1, refs)
        visit(node.get("items"), lambda value: wrap([value]), key, depth + 1, refs)
        visit(node.get("additionalProperties"), lambda value: wrap({"extra-key": value}),
              key, depth + 1, refs)

    visit(schema, lambda value: value)
    # Exercise the policy's negative patternProperties and the permitted exception.
    for name in ("ignore", "ignore-custom", "ignore-unreachable", "security", "custom"):
        for value in (True, False, {}, {"block": True}):
            text = json.dumps({"config": {"policy": {name: value}}}, separators=(",", ":"))
            manifests[text] = None
    return list(manifests)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("phar", type=Path)
    parser.add_argument("--php", default=shutil.which("php"))
    parser.add_argument("--php-rs", type=Path, default=Path("target/release/php-rs"))
    args = parser.parse_args()
    phar = str(args.phar.resolve(strict=True))
    vm = str(args.php_rs.resolve(strict=True))
    env = {key: value for key, value in os.environ.items()
           if not key.startswith(("COMPOSER", "PHP_RS_COMPOSER"))}
    schema = json.loads(subprocess.check_output(
        [args.php, "-r", BOOT + "echo $schema;", phar], env=env, timeout=30))
    manifests = corpus(schema)
    unicode_manifests = [
        {"description": "中文描述"},
        {"keywords": ["café", "日本語", "😀"]},
        {"description": "مكتبة", "keywords": ["библиотека"]},
    ]
    unicode_start = len(manifests)
    manifests += [json.dumps(manifest, ensure_ascii=ascii_only)
                  for ascii_only in (False, True) for manifest in unicode_manifests]
    manifests += [json.dumps({"description": "中文", "keywords": ["café", 42]}),
                  json.dumps({"description": "中文", "name": "示例/包"}),
                  json.dumps({"keywords": ["日本語"], "homepage": "invalid"})]
    data = ("\n".join(manifests) + "\n").encode()

    def accepted(binary, mode, env):
        output = subprocess.check_output(
            [binary, "-r", BOOT + CHECK, phar, mode], input=data, env=env, timeout=180)
        return {int(index) for index in output.splitlines()}

    official = accepted(args.php, "official", env)
    native_env = env | {"PHP_RS_COMPOSER_NATIVE_SCHEMA": "1"}
    native = accepted(vm, "native", native_env)
    assert set(range(unicode_start, unicode_start + 2 * len(unicode_manifests))) <= native
    extra = sorted(native - official)
    if extra:
        examples = "\n".join(manifests[index] for index in extra[:10])
        raise SystemExit(f"Native validation accepted {len(extra)} rejected manifests:\n{examples}")
    if not native:
        raise SystemExit("Native validation accepted no manifests")
    print(f"{len(manifests)} manifests, {len(native)} native accepts, "
          f"{len(official - native)} valid fallbacks, no false accepts")
    check_runtime_limits(vm, phar, env, native_env)
    check_package_names(args.php, vm, phar, env, native_env)
    check_package_metadata(args.php, vm, phar, env, native_env)
    check_metadata_expansion(args.php, vm, phar, env, native_env)
    check_version_stability(args.php, vm, phar, env, native_env)
    check_branch_aliases(args.php, vm, phar, env, native_env)


if __name__ == "__main__":
    main()
