<?php
/**
 * Regenerate crates/php-engine/src/builtins/tokenizer_ids.rs.
 *
 * Usage:
 *   php scripts/gen_tokenizer_ids.php /opt/homebrew/bin/php > /tmp/tokenizer_ids.rs
 *   php scripts/gen_tokenizer_ids.php /opt/homebrew/bin/php \
 *       crates/php-engine/src/builtins/tokenizer_ids.rs
 *
 * The `T_*` values are the reference build's: ext/tokenizer hands them out from
 * zend_language_parser.h, so they are not derivable from php-rs's own grammar
 * (lrpar numbers its terminals itself). The script reads the names out of
 * php-src's `ext/tokenizer/tokenizer_data.stub.php` (each `@cvalue T_...`)
 * and asks the reference PHP for each value, exactly like
 * gen_stub_constants.php, so no numbers are copied into the script. Run it
 * with the same `/opt/homebrew/bin/php` the differential suite uses.
 *
 * The table holds both directions: `id` for token_get_all()'s `[id, text,
 * line]` elements and `name` for token_name()/PhpToken::getTokenName().
 * `T_DOUBLE_COLON` and `T_PAAMAYIM_NEKUDOTAYIM` share a value:
 * `get_token_type_name()` reports the canonical `T_DOUBLE_COLON` for it, which
 * is the alias the name table has to use.
 */

error_reporting(0);

if ($argc < 2) {
    fwrite(STDERR, "Usage: php scripts/gen_tokenizer_ids.php /path/to/php [output.rs]\n");
    exit(1);
}

$REF = $argv[1];
if (!is_executable($REF)) {
    fwrite(STDERR, "error: $REF is not executable\n");
    exit(1);
}

// The values come from the reference binary, so run the resolver in it rather
// than in whatever `php` started this script (only stdout is the table).
if (realpath(PHP_BINARY) !== realpath($REF)) {
    $err = tempnam(sys_get_temp_dir(), 'tok_ids_err');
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

$src = dirname(__DIR__, 2) . '/ext/tokenizer/tokenizer_data.stub.php';
if (!is_file($src)) {
    // fall back to the php-src checkout this repo is developed against
    $src = getenv('PHP_SRC') ?: '/Users/eagle/Sourcecode/php-src';
    $src .= '/ext/tokenizer/tokenizer_data.stub.php';
}
if (!is_file($src)) {
    fwrite(STDERR, "error: tokenizer_data.stub.php not found\n");
    exit(1);
}

// `@cvalue T_X` above `const T_Y = UNKNOWN;`: declaration order matters (the
// names sorted by first appearance are the ones get_token_type_name() reports)
$names = [];
foreach (PhpToken::tokenize(file_get_contents($src)) as $i => $t) {
    if (!$t->is(T_DOC_COMMENT) || !preg_match('/@cvalue\s+(T_[A-Z0-9_]+)/', $t->text, $m)) {
        continue;
    }
    $names[] = $m[1];
}
if (!$names) {
    fwrite(STDERR, "error: no @cvalue T_* declarations in $src\n");
    exit(1);
}
// `T_DOUBLE_COLON` is declared as another `@cvalue T_PAAMAYIM_NEKUDOTAYIM`
// alias, and get_token_type_name() answers with it
$last = count($names) - 1;
if ($names[$last] === 'T_PAAMAYIM_NEKUDOTAYIM') {
    $names[$last] = 'T_DOUBLE_COLON';
}

$id = [];
$canonical = [];
foreach ($names as $n) {
    if (!defined($n)) {
        fwrite(STDERR, "skipped (not defined by $REF): $n\n");
        continue;
    }
    $v = constant($n);
    $id[$n] = $v;
    // the first name declaring an id is the canonical one, except that the
    // `T_DOUBLE_COLON` alias replaces the `T_PAAMAYIM_NEKUDOTAYIM` it repeats
    if ($n === 'T_DOUBLE_COLON') {
        $canonical[$v] = $n;
    } else {
        $canonical[$v] ??= $n;
    }
}

ksort($id);
ksort($canonical);
$w = fn(string $s): string => '"' . addcslashes($s, "\\\"") . '"';
$out = "//! Generated token ids and names for ext/tokenizer (see\n";
$out .= "//! scripts/gen_tokenizer_ids.php).\n//!\n";
$out .= "//! Regenerate with:\n//!\n";
$out .= "//! ```text\n";
$out .= "//! php scripts/gen_tokenizer_ids.php /opt/homebrew/bin/php \\\n";
$out .= "//!     > crates/php-engine/src/builtins/tokenizer_ids.rs\n";
$out .= "//! ```\n//!\n";
$out .= "//! Do not edit by hand.\n\n";
$out .= "/// `T_*` name -> value (`zend_language_parser.h` of the reference build).\n";
$out .= "static IDS: &[(&str, i64)] = &[\n";
foreach ($id as $n => $v) {
    $out .= "    ({$w($n)}, $v),\n";
}
$out .= "];\n\n";
$out .= "/// Value -> the name `get_token_type_name()` reports for it.\n";
$out .= "static NAMES: &[(i64, &str)] = &[\n";
foreach ($canonical as $v => $n) {
    $out .= "    ($v, {$w($n)}),\n";
}
$out .= "];\n\n";
$out .= "/// `T_*` value for a lexer token name.\n";
$out .= "pub fn id(name: &str) -> Option<i64> {\n";
$out .= "    IDS.iter().find(|(n, _)| *n == name).map(|(_, v)| *v)\n";
$out .= "}\n\n";
$out .= "/// `get_token_type_name()`: None when the id has no name.\n";
$out .= "pub fn name(id: i64) -> Option<&'static str> {\n";
$out .= "    NAMES.iter().find(|(v, _)| *v == id).map(|(_, n)| *n)\n";
$out .= "}\n";

$tmp = tempnam(sys_get_temp_dir(), 'tok_ids');
file_put_contents($tmp, $out);
$rustfmt = trim((string) shell_exec('command -v rustfmt 2>/dev/null'));
if ($rustfmt !== '') {
    $fmt = [];
    $status = 0;
    exec(escapeshellarg($rustfmt) . ' --edition 2024 ' . escapeshellarg($tmp) . ' 2>&1', $fmt, $status);
    if ($status !== 0) {
        fwrite(STDERR, "error: rustfmt failed:\n" . implode("\n", $fmt) . "\n");
        exit(1);
    }
}
if ($argc > 2) {
    file_put_contents($argv[2], file_get_contents($tmp));
} else {
    echo file_get_contents($tmp);
}
unlink($tmp);
fwrite(STDERR, sprintf("resolved %d token ids (%d names)\n", count($id), count($canonical)));
