<?php
/**
 * Regenerate crates/php-engine/src/builtins/stub_consts.rs.
 *
 * Usage:
 *   php scripts/gen_stub_constants.php /path/to/reference/php [output.rs]
 *
 * The table is platform-specific (AF_INET6, SO_*, CURLOPT_* come from the
 * reference build's headers). Linux builds use the sibling table generated
 * with a Linux PHP 8.5; see docs/linux-testing.md.
 *
 * The manifest in scripts/reference_constant_inputs.json records the constant
 * names and their `@cvalue` metadata. The script asks the reference PHP binary
 * for each declared value using the same binary as the differential tests.
 * It emits two lookup tables for the engine:
 *
 *   GLOBAL_CONSTANTS   global constants, registered when not already
 *                      defined by builtins/constants.rs
 *   CLASS_CONSTANTS    `@cvalue` class constants, substituted into the class
 *                      declaration by builtins/classes.rs
 *
 * Constants the reference PHP does not define are reported to stderr and left
 * out of the table; they stay `UNKNOWN` and report as undefined at run time.
 * The same reference binary must be used to regenerate byte-identical output.
 */

// Reading deprecated constants would otherwise print the notices into the
// table on stdout (CLI's display_errors default).
error_reporting(0);

if ($argc < 2) {
    fwrite(STDERR, "Usage: php scripts/gen_stub_constants.php /path/to/php [output.rs]\n");
    exit(1);
}

$REF = $argv[1];
if (!is_executable($REF)) {
    fwrite(STDERR, "error: $REF is not executable\n");
    exit(1);
}

$MANIFEST = __DIR__ . '/reference_constant_inputs.json';
if (!is_file($MANIFEST)) {
    fwrite(STDERR, "error: constant manifest not found at $MANIFEST\n");
    exit(1);
}

// The values come from the reference binary, so run the resolver in it rather
// than in whatever `php` started this script. Only stdout is the table;
// diagnostics (including deprecation notices) stay on stderr.
if (realpath(PHP_BINARY) !== realpath($REF)) {
    $err = tempnam(sys_get_temp_dir(), 'reference_consts_err');
    $out = [];
    $status = 0;
    exec(escapeshellarg($REF) . ' -n ' . escapeshellarg(__FILE__) . ' ' . escapeshellarg($REF)
        . (isset($argv[2]) ? ' ' . escapeshellarg($argv[2]) : '')
        . ' 2>' . escapeshellarg($err), $out, $status);
    echo implode("\n", $out), "\n";
    fwrite(STDERR, file_get_contents($err));
    unlink($err);
    exit($status);
}

/** Manifest rows are [fully-qualified name, @cvalue (or null), unknown]. */
function constant_inputs(string $manifest): array
{
    $rows = json_decode(file_get_contents($manifest), true, flags: JSON_THROW_ON_ERROR);
    return array_map(static fn(array $row): array => [
        'full' => $row[0], 'cvalue' => $row[1], 'unknown' => $row[2],
    ], $rows);
}

/** Rust literal for a PHP value, or null when the type has no representation. */
function rust_value(mixed $v): ?string
{
    if ($v === null) {
        return 'ConstVal::Null';
    }
    if (is_bool($v)) {
        return 'ConstVal::Bool(' . ($v ? 'true' : 'false') . ')';
    }
    if (is_int($v)) {
        return 'ConstVal::Int(' . $v . ')';
    }
    if (is_float($v)) {
        if (is_nan($v)) {
            return 'ConstVal::Float(f64::NAN)';
        }
        if (is_infinite($v)) {
            return 'ConstVal::Float(' . ($v > 0 ? 'f64::INFINITY' : 'f64::NEG_INFINITY') . ')';
        }
        // Encode the reference's exact IEEE 754 value, including signed zero.
        $bits = implode('_', str_split(bin2hex(pack('E', $v)), 4));
        return "ConstVal::Float(f64::from_bits(0x$bits))";
    }
    if (is_string($v)) {
        if (preg_match('//u', $v) !== 1) {
            return null;
        }
        $s = str_replace(['\\', '"'], ['\\\\', '\\"'], $v);
        $s = preg_replace_callback('/[\x00-\x1f\x7f]/', fn($m) => sprintf('\\u{%x}', ord($m[0])), $s);
        return 'ConstVal::Str("' . $s . '")';
    }
    return null;
}

$globals = [];
$classes = [];
$skipped = [];
$seen = [];

/**
 * Value of a `@cvalue` that names a PHP class constant (`Pdo\Mysql::ATTR_X`),
 * or null when it is a C constant the reference build does not expose.
 * The 8.5 deprecated aliases on `PDO` are declared this way.
 */
function cvalue_class_constant(?string $cvalue): mixed
{
    if ($cvalue === null || !str_contains($cvalue, '::')) {
        return null;
    }
    [$cls, $name] = explode('::', $cvalue, 2);
    try {
        $rc = new ReflectionClass($cls);
    } catch (Throwable $e) {
        return null;
    }
    return $rc->hasConstant($name) ? $rc->getConstant($name) : null;
}

foreach (constant_inputs($MANIFEST) as $row) {
    $full = $row['full'];
    // These come from the running build or its build-identity table.
    if (in_array($full, [
        'DEFAULT_INCLUDE_PATH', 'PHP_BINARY', 'PHP_BUILD_DATE', 'PHP_BUILD_PROVIDER',
        'PHP_PREFIX', 'PHP_BINDIR', 'PHP_SBINDIR', 'PHP_LIBDIR', 'PHP_DATADIR',
        'PHP_SYSCONFDIR', 'PHP_LOCALSTATEDIR', 'PHP_CONFIG_FILE_PATH',
        'PHP_CONFIG_FILE_SCAN_DIR', 'PHP_EXTENSION_DIR', 'PHP_MANDIR',
        'PEAR_INSTALL_DIR', 'PEAR_EXTENSION_DIR', 'PHP_EXTRA_VERSION',
        'PHP_RELEASE_VERSION', 'PHP_VERSION', 'PHP_VERSION_ID',
    ], true)) {
        continue;
    }
    if (str_contains($full, '::')) {
        if ($row['cvalue'] === null || !$row['unknown']) {
            continue; // Literal class constants are supplied by their Rust declarations.
        }
        [$cls, $name] = explode('::', $full, 2);
        if ($cls !== '') {
            try {
                $rc = new ReflectionClass($cls);
            } catch (Throwable $e) {
                $rc = null;
            }
            if ($rc !== null && $rc->hasConstant($name)) {
                $key = "$full";
                if (isset($seen[$key])) {
                    if ($seen[$key] !== [$full, 'class']) {
                        fwrite(STDERR, "error: duplicate class constant $full\n");
                        exit(1);
                    }
                    continue;
                }
                $seen[$key] = [$full, 'class'];
                $classes[] = $full;
                $classesValue[$full] = $rc->getConstant($name);
                continue;
            }
            // a `@cvalue` naming another class's constant (the deprecated
            // `PDO::MYSQL_ATTR_*` aliases point at `Pdo\Mysql::ATTR_*`)
            $via_cvalue = $rc === null ? cvalue_class_constant($row['cvalue']) : null;
            if ($via_cvalue !== null) {
                $key = "$full";
                if (isset($seen[$key])) {
                    continue;
                }
                $seen[$key] = [$full, 'class'];
                $classes[] = $full;
                $classesValue[$full] = $via_cvalue;
                continue;
            }
        }
        $skipped[] = [$row['cvalue'], $full, 'class'];
        continue;
    }
    if (!defined($full)) {
        $skipped[] = [$row['cvalue'], $full, 'global'];
        continue;
    }
    if (isset($seen[$full])) {
        if ($globalsValue[$full] !== constant($full)) {
            fwrite(STDERR, "error: $full is declared twice with different values\n");
            exit(1);
        }
        continue;
    }
    $seen[$full] = [$full, 'global'];
    $globals[] = $full;
    $globalsValue[$full] = constant($full);
}

$emit = [];
foreach ($globals as $name) {
    $v = rust_value($globalsValue[$name]);
    if ($v === null) {
        $skipped[] = ['', $name, 'type'];
        continue;
    }
    // a namespaced name (`Dom\INDEX_SIZE_ERR`) keeps its backslash
    $emit["g\0$name"] = "    (\"" . addslashes($name) . "\", $v),\n";
}
foreach ($classes as $full) {
    [$cls, $name] = explode('::', $full, 2);
    $v = rust_value($classesValue[$full]);
    if ($v === null) {
        $skipped[] = ['', $full, 'type'];
        continue;
    }
    $lc = addslashes(strtolower($cls));
    if ($lc === 'ffi' && $name === '__BIGGEST_ALIGNMENT__') {
        $v = 'ConstVal::Int(super::ffi::BIGGEST_ALIGNMENT as i64)';
    }
    $emit["c\0$lc\0$name"] = "    (\"$lc\", \"" . addslashes($name) . "\", $v),\n";
}
ksort($emit, SORT_STRING);
$global_out = '';
$class_out = '';
foreach ($emit as $k => $line) {
    if ($k[0] === 'g') {
        $global_out .= $line;
    } else {
        $class_out .= $line;
    }
}

$rust = "//! Generated constant values from the reference PHP build.\n";
$rust .= "//!\n";
$rust .= "//! See AGENTS.md for platform-specific regeneration instructions.\n";
$rust .= "//! Do not edit by hand.\n\n";
$rust .= "/// Constant value resolved from the reference PHP build.\n";
$rust .= "#[derive(Clone, Copy)]\n";
$rust .= "pub enum ConstVal {\n";
$rust .= "    Int(i64),\n";
$rust .= "    Float(f64),\n";
$rust .= "    Str(&'static str),\n";
$rust .= "    Bool(bool),\n";
$rust .= "    Null,\n";
$rust .= "}\n\n";
$rust .= "/// Global constants from the reference manifest, sorted by name.\n";
$rust .= "pub static GLOBAL_CONSTANTS: &[(&str, ConstVal)] = &[\n";
$rust .= $global_out;
$rust .= "];\n\n";
$rust .= "/// `@cvalue` class constants, sorted by (lowercase class, constant).\n";
$rust .= "pub static CLASS_CONSTANTS: &[(&str, &str, ConstVal)] = &[\n";
$rust .= $class_out;
$rust .= "];\n";

foreach ($skipped as [$cvalue, $full, $why]) {
    fwrite(STDERR, "skipped ($why): " . ($cvalue === '' ? $full : "$cvalue -> $full") . "\n");
}
fwrite(STDERR, sprintf(
    "resolved %d global, %d class constants; skipped %d\n",
    substr_count($global_out, "\n"),
    substr_count($class_out, "\n"),
    count($skipped)
));

$tmp = tempnam(sys_get_temp_dir(), 'reference_consts');
file_put_contents($tmp, $rust);

$rustfmt = trim((string) shell_exec('command -v rustfmt 2>/dev/null'));
if ($rustfmt === '') {
    fwrite(STDERR, "warning: rustfmt not found on PATH; output is not formatted\n");
    $formatted = $rust;
} else {
    $fmt_out = [];
    $status = 0;
    exec(escapeshellarg($rustfmt) . ' --edition 2024 ' . escapeshellarg($tmp) . ' 2>&1', $fmt_out, $status);
    if ($status !== 0) {
        fwrite(STDERR, "error: rustfmt failed:\n" . implode("\n", $fmt_out) . "\n");
        exit(1);
    }
    $formatted = file_get_contents($tmp);
}
unlink($tmp);

if ($argc > 2) {
    file_put_contents($argv[2], $formatted);
} else {
    echo $formatted;
}
