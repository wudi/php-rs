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
 * The stubs in crates/php-engine/stubs/ declare their constants as
 * `@cvalue C_NAME` + `= UNKNOWN`; this script reads every such declaration and
 * asks the reference PHP binary for the value of the constant under its
 * declared name (the same binary the differential tests compare against), then
 * emits a lookup table used by the engine:
 *
 *   GLOBAL_CONSTANTS   global stub constants, registered when not already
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

$STUBS = dirname(__DIR__) . '/crates/php-engine/stubs';
if (!is_dir($STUBS)) {
    fwrite(STDERR, "error: stub directory not found at $STUBS\n");
    exit(1);
}

// The values come from the reference binary, so run the resolver in it rather
// than in whatever `php` started this script. Only stdout is the table;
// diagnostics (including deprecation notices) stay on stderr.
if (realpath(PHP_BINARY) !== realpath($REF)) {
    $err = tempnam(sys_get_temp_dir(), 'stub_consts_err');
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

/** Every `const` declaration in the stubs, with its `@cvalue` name if it has one. */
function stub_constants(string $dir): array
{
    $rows = [];
    $files = glob("$dir/*.php");
    sort($files);
    foreach ($files as $file) {
        $toks = PhpToken::tokenize(file_get_contents($file));
        $n = count($toks);
        $ns = '';
        $depth = 0;
        $class = null;
        $classDepth = null;
        for ($i = 0; $i < $n; $i++) {
            $t = $toks[$i];
            if ($t->is(T_NAMESPACE)) {
                $j = $i + 1;
                $name = '';
                while ($j < $n && $toks[$j]->text !== ';' && $toks[$j]->text !== '{') {
                    $name .= $toks[$j]->text;
                    $j++;
                }
                $ns = trim($name);
            }
            if ($t->text === '{') {
                $depth++;
            } elseif ($t->text === '}') {
                $depth--;
                if ($classDepth !== null && $depth < $classDepth) {
                    $class = null;
                    $classDepth = null;
                }
            }
            if ($t->is(T_CLASS) || $t->is(T_INTERFACE) || $t->is(T_TRAIT) || $t->is(T_ENUM)) {
                $j = $i + 1;
                while ($j < $n && !$toks[$j]->is(T_STRING)) {
                    $j++;
                }
                $class = $toks[$j]->text;
                $classDepth = $depth + 1;
            }
            if (!$t->is(T_CONST)) {
                continue;
            }
            // `const [type] NAME = VALUE;` — the name is the last token before `=`
            $eq = $i;
            while ($eq < $n && $toks[$eq]->text !== '=') {
                $eq++;
            }
            $k = $eq - 1;
            while ($k > $i && $toks[$k]->is(T_WHITESPACE)) {
                $k--;
            }
            $name = $toks[$k]->text;
            // docblock above, skipping an attribute and visibility/static/final
            $cvalue = null;
            for ($k = $i - 1; $k >= 0; $k--) {
                $tk = $toks[$k];
                if ($tk->is(T_WHITESPACE)) {
                    continue;
                }
                if ($tk->is(T_PUBLIC) || $tk->is(T_PROTECTED) || $tk->is(T_PRIVATE)
                    || $tk->is(T_STATIC) || $tk->is(T_FINAL)) {
                    continue;
                }
                if ($tk->is(T_DOC_COMMENT)) {
                    if (preg_match('/@cvalue\s+(\S+)/', $tk->text, $m)) {
                        $cvalue = $m[1];
                    }
                    break;
                }
                if ($tk->text === ']') {
                    $d = 1;
                    // `#[` is a single T_ATTRIBUTE token whose text is "#["
                    for ($k--; $k >= 0 && $d > 0; $k--) {
                        if ($toks[$k]->text === ']') {
                            $d++;
                        } elseif ($toks[$k]->text === '[' || $toks[$k]->is(T_ATTRIBUTE)) {
                            // `#[` is one T_ATTRIBUTE token, not `[`
                            $d--;
                        }
                    }
                    continue;
                }
                break;
            }
            // value text, for `= UNKNOWN` detection and literal passthrough
            $j = $eq + 1;
            $val = '';
            $d = 0;
            for (; $j < $n; $j++) {
                $tx = $toks[$j]->text;
                if ($tx === ';' && $d === 0) {
                    break;
                }
                if ($tx === '[' || $tx === '(') {
                    $d++;
                } elseif ($tx === ']' || $tx === ')') {
                    $d--;
                }
                $val .= $tx;
            }
            $prefix = $ns === '' ? '' : "$ns\\";
            $rows[] = [
                'file' => basename($file),
                'class' => $class,
                'full' => $class === null ? $prefix . $name : $prefix . "$class::$name",
                'cvalue' => $cvalue,
                'unknown' => trim($val) === 'UNKNOWN',
            ];
        }
    }
    return $rows;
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

foreach (stub_constants($STUBS) as $row) {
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
            continue; // literal class constants are compiled from the stub as they are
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

$rust = "//! Generated stub constant values (see scripts/gen_stub_constants.php).\n";
$rust .= "//!\n";
$rust .= "//! See AGENTS.md for platform-specific regeneration instructions.\n";
$rust .= "//! Do not edit by hand.\n\n";
$rust .= "/// Value of a stub constant resolved from the reference PHP build.\n";
$rust .= "#[derive(Clone, Copy)]\n";
$rust .= "pub enum ConstVal {\n";
$rust .= "    Int(i64),\n";
$rust .= "    Float(f64),\n";
$rust .= "    Str(&'static str),\n";
$rust .= "    Bool(bool),\n";
$rust .= "    Null,\n";
$rust .= "}\n\n";
$rust .= "/// Global `@cvalue` constants declared by the stubs, sorted by name.\n";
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

if ($argc > 2) {
    $tmp = tempnam(sys_get_temp_dir(), 'stub_consts');
    file_put_contents($tmp, $rust);
} else {
    $tmp = tempnam(sys_get_temp_dir(), 'stub_consts');
    file_put_contents($tmp, $rust);
}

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
