<?php
/**
 * Regenerate crates/php-engine/src/builtins/mb_tables.rs from a php-src checkout.
 *
 * Usage:
 *   php scripts/gen_mbstring_tables.php /path/to/php-src > /tmp/mb_tables.rs
 *   php scripts/gen_mbstring_tables.php /path/to/php-src crates/php-engine/src/builtins/mb_tables.rs
 *
 * With one argument the file is written to stdout; with two it is written in
 * place. The output is piped through `rustfmt` (found on PATH) so the result is
 * `cargo fmt --check` clean.
 *
 * Everything is parsed out of the php-src tree; no table data is copied here:
 *
 *   libmbfl/filters/mbfilter_singlebyte.c   ISO-8859-2..16, CP125x, CP8xx, KOI8, ARMSCII-8
 *   libmbfl/filters/mbfilter_cjk.c          mblen tables, CP950/GB18030 PUA ranges
 *   libmbfl/filters/mbfilter_utf8.c         mblen table, emoji PUA ranges
 *   libmbfl/filters/mbfilter_*.c            encoding name/mime/alias structs
 *   libmbfl/mbfl/mbfl_encoding.c            encoding list order
 *   libmbfl/filters/unicode_table_*.h       JIS/Big5/CP936/CNS11643/GB18030/UHC
 *   libmbfl/filters/cp932_table.h           cp932ext3_eucjp_table
 *   libmbfl/filters/sjis_mac2uni.h          MacJapanese tables
 *   libmbfl/filters/emoji2uni.h             mobile emoji tables
 *   libmbfl/filters/html_entities.c         HTML entity names
 *   libmbfl/mbfl/eaw_table.h                double-width ranges
 *   unicode_data.h                          case mappings, CASED, CASE_IGNORABLE
 *   rare_cp_bitvec.h                        rare-codepoint bitvec
 *
 * The JIS X 0208 table is `jisx0208_ucs_table` from unicode_table_jis.h, zero
 * padded to 8836 entries because php-rs indexes it as a full 94x94 grid.
 *
 * Known deviation: `MBLEN_UTF8` keeps 2 at 0xC0/0xC1 although php-src has had 1
 * there since 2011 (71a94c2225b). The value is preserved so regenerating does
 * not change behavior; see the override below.
 */

if ($argc < 2) {
    fwrite(STDERR, "Usage: php scripts/gen_mbstring_tables.php /path/to/php-src [output.rs]\n");
    exit(1);
}

$SRC = rtrim($argv[1], '/');
$FILTERS = "$SRC/ext/mbstring/libmbfl/filters";
$MBFL = "$SRC/ext/mbstring/libmbfl/mbfl";
$MBSTRING = "$SRC/ext/mbstring";

foreach (['unicode_data.h' => "$MBSTRING/unicode_data.h", 'rare_cp_bitvec.h' => "$MBSTRING/rare_cp_bitvec.h"] as $name => $path) {
    if (!is_file($path)) {
        fwrite(STDERR, "error: $path not found; is $SRC a php-src checkout?\n");
        exit(1);
    }
}

function read_file(string $path): string
{
    $s = file_get_contents($path);
    if ($s === false) {
        fwrite(STDERR, "error: cannot read $path\n");
        exit(1);
    }
    return $s;
}

/** Remove C comments, keeping line structure so // in strings is rare enough. */
function strip_c_comments(string $s): string
{
    $s = preg_replace('~/\*.*?\*/~s', ' ', $s);
    $s = preg_replace('~//[^\n]*~', ' ', $s);
    return $s;
}

/**
 * Read the body of a C array initializer named $name, matched by
 * `<name>[n][m] = { ... }`, and return it as text.
 */
function c_array_body(string $src, string $name, string $file): string
{
    $re = '/\b' . preg_quote($name, '/') . '\s*\[\s*\d*\s*\](\s*\[\s*\d*\s*\])?\s*=\s*\{/';
    if (!preg_match($re, $src, $m, PREG_OFFSET_CAPTURE)) {
        fwrite(STDERR, "error: $name not found in $file\n");
        exit(1);
    }
    $i = $m[0][1] + strlen($m[0][0]);
    $depth = 1;
    $n = strlen($src);
    for ($j = $i; $j < $n; $j++) {
        if ($src[$j] === '{') {
            $depth++;
        } elseif ($src[$j] === '}') {
            if (--$depth === 0) {
                return substr($src, $i, $j - $i);
            }
        }
    }
    fwrite(STDERR, "error: unterminated $name in $file\n");
    exit(1);
}

/** Flat integer list from a C array initializer (signed, for the case tables). */
function c_ints(string $src, string $name, string $file): array
{
    $body = strip_c_comments(c_array_body($src, $name, $file));
    preg_match_all('/(?<![0-9A-Za-z_])-?(?:0[xX][0-9A-Fa-f]+|\d+)/', $body, $m);
    return array_map(fn($v) => intval($v, 0), $m[0]);
}

/** Nested integer rows from a C array initializer of the form { {..}, {..} }. */
function c_rows(string $src, string $name, string $file): array
{
    $body = strip_c_comments(c_array_body($src, $name, $file));
    preg_match_all('/\{([^}]*)\}/', $body, $m);
    $rows = [];
    foreach ($m[1] as $row) {
        preg_match_all('/0[xX][0-9A-Fa-f]+|\b\d+\b/', $row, $v);
        $rows[] = array_map(fn($x) => intval($x, 0), $v[0]);
    }
    return $rows;
}

/** Read a C int constant, e.g. `static const int name = 0x1234;`. */
function c_int(string $src, string $name, string $file): int
{
    $re = '/\b' . preg_quote($name, '/') . '\s*=\s*(-?0[xX][0-9A-Fa-f]+|-?\d+)\s*;/';
    if (!preg_match($re, $src, $m)) {
        fwrite(STDERR, "error: $name not found in $file\n");
        exit(1);
    }
    return intval($m[1], 0);
}

/** C string list from `{ "a", "b", NULL }`. */
function c_strings(string $src, string $name, string $file): array
{
    $body = strip_c_comments(c_array_body($src, $name, $file));
    preg_match_all('/"((?:[^"\\\\]|\\\\.)*)"/', $body, $m);
    return $m[1];
}

// ---------------------------------------------------------------- emitters

/**
 * Hex literal. $pad is the minimum number of digits; $upper matches the
 * php-src source casing of the table being copied (upper for most, lower for
 * tables whose C source is lower case).
 */
function hex(int $v, int $pad = 0, bool $upper = true): string
{
    $digits = $upper ? strtoupper(dechex($v)) : dechex($v);
    return '0x' . str_pad($digits, $pad, '0', STR_PAD_LEFT);
}

/** `pub static NAME: [u16; N] = [ ... ];` (one line; rustfmt wraps it). */
function emit_array(string $name, array $vals, string $ty = 'u16', ?string $doc = null, int $pad = 4, bool $upper = true, string $kw = 'static', bool $bare_zero = false): string
{
    $items = array_map(fn($v) => $ty === 'u8' ? (string) $v : ($bare_zero && $v === 0 ? '0' : hex($v, $pad, $upper)), $vals);
    $out = $doc === null ? '' : "/// $doc\n";
    return $out . "pub $kw $name: [$ty; " . count($vals) . '] = [' . implode(', ', $items) . "];\n";
}

/** `pub static NAME: &[u16] = &[ ... ];` */
function emit_slice(string $name, array $vals, string $ty = 'u16', ?string $doc = null, int $pad = 4, bool $upper = true): string
{
    $items = array_map(fn($v) => hex($v, $pad, $upper), $vals);
    $out = $doc === null ? '' : "/// $doc\n";
    return $out . "pub static $name: &[$ty] = &[" . implode(', ', $items) . "];\n";
}

/** `pub static NAME: [[u16; W]; N] = [ [..], .. ];` */
function emit_matrix(string $name, array $rows, string $ty = 'u16', ?string $doc = null, int $pad = 4, bool $upper = true): string
{
    $w = count($rows[0]);
    $items = [];
    foreach ($rows as $row) {
        if (count($row) !== $w) {
            fwrite(STDERR, "error: ragged row in $name\n");
            exit(1);
        }
        $items[] = '[' . implode(', ', array_map(fn($v) => hex($v, $pad, $upper), $row)) . ']';
    }
    $out = $doc === null ? '' : "/// $doc\n";
    return $out . "pub static $name: [[$ty; $w]; " . count($rows) . '] = [' . implode(', ', $items) . "];\n";
}

/** `pub static NAME: &[[u16; W]] = &[ [..], .. ];` */
function emit_slice_matrix(string $name, array $rows, string $ty = 'u16', ?string $doc = null, int $pad = 4, bool $upper = true): string
{
    $w = count($rows[0]);
    $items = [];
    foreach ($rows as $row) {
        if (count($row) !== $w) {
            fwrite(STDERR, "error: ragged row in $name\n");
            exit(1);
        }
        $items[] = '[' . implode(', ', array_map(fn($v) => hex($v, $pad, $upper), $row)) . ']';
    }
    $out = $doc === null ? '' : "/// $doc\n";
    return $out . "pub static $name: &[[$ty; $w]] = &[" . implode(', ', $items) . "];\n";
}

/** `pub const NAME: &[(u32, u32)] = &[ (a, b), .. ];` */
function emit_pairs(string $name, array $pairs, ?string $doc = null, int $pad = 0, bool $upper = true): string
{
    $items = array_map(fn($p) => '(' . hex($p[0], $pad, $upper) . ', ' . hex($p[1], $pad, $upper) . ')', $pairs);
    $out = $doc === null ? '' : "/// $doc\n";
    return $out . "pub const $name: &[(u32, u32)] = &[" . implode(', ', $items) . "];\n";
}

/** `pub const NAME: &[(u32, &[u32])] = &[ (a, &[..]), .. ];` */
function emit_full_pairs(string $name, array $pairs, ?string $doc = null, int $pad = 0, bool $upper = true): string
{
    $items = [];
    foreach ($pairs as [$cp, $seq]) {
        $items[] = '(' . hex($cp, $pad, $upper) . ', &[' . implode(', ', array_map(fn($v) => hex($v, $pad, $upper), $seq)) . '])';
    }
    $out = $doc === null ? '' : "/// $doc\n";
    return $out . "pub const $name: &[(u32, &[u32])] = &[" . implode(', ', $items) . "];\n";
}

// ---------------------------------------------------------------- encodings

$singlebyte = read_file("$FILTERS/mbfilter_singlebyte.c");
$cjk = read_file("$FILTERS/mbfilter_cjk.c");
$utf8c = read_file("$FILTERS/mbfilter_utf8.c");
$encodings_c = read_file("$MBFL/mbfl_encoding.c");

// Collect `mbfl_encoding_*` structs from every filter source, plus the
// DEF_SB / DEF_SB_TBL macros in mbfilter_singlebyte.c, which are expanded by
// hand here because they define whole encoding structs.
$structs = [];       // name => [name, mime, aliases[], kind]
$alias_arrays = [];  // C array name => [alias, ..]

$all_filter_src = '';
foreach (glob("$FILTERS/*.c") as $f) {
    $all_filter_src .= read_file($f) . "\n";
}
foreach (glob("$MBFL/*.c") as $f) {
    $all_filter_src .= read_file($f) . "\n";
}

preg_match_all('/(?:static\s+)?const char \*(\w+)\[\]\s*=\s*\{([^}]*)\};/', $all_filter_src, $m, PREG_SET_ORDER);
foreach ($m as $a) {
    preg_match_all('/"([^"]*)"/', $a[2], $v);
    $alias_arrays[$a[1]] = $v[1];
}

// Encoding struct bodies: split top-level comma-separated fields.
preg_match_all('/const mbfl_encoding (mbfl_encoding_\w+)\s*=\s*\{(.*?)\n\};/s', $all_filter_src, $m, PREG_SET_ORDER);
foreach ($m as $e) {
    $fields = [];
    $cur = '';
    $depth = 0;
    foreach (str_split($e[2]) as $ch) {
        if ($ch === '{') $depth++;
        if ($ch === '}') $depth--;
        if ($ch === ',' && $depth === 0) {
            $fields[] = trim($cur);
            $cur = '';
        } else {
            $cur .= $ch;
        }
    }
    if (trim($cur) !== '') {
        $fields[] = trim($cur);
    }
    $structs[$e[1]] = [
        'name' => json_decode($fields[1]),
        'mime' => $fields[2] === 'NULL' ? '' : json_decode($fields[2]),
        'aliases' => $fields[3] === 'NULL' ? [] : ($alias_arrays[$fields[3]] ?? []),
    ];
}

// DEF_SB(id, name, mime, aliases) and DEF_SB_TBL(id, name, mime, aliases, ..).
preg_match_all('/DEF_SB(?:_TBL)?\(\s*(\w+)\s*,\s*"([^"]*)"\s*,\s*"([^"]*)"\s*,\s*(\w+)/', $singlebyte, $m, PREG_SET_ORDER);
foreach ($m as $e) {
    $structs["mbfl_encoding_$e[1]"] = [
        'name' => $e[2],
        'mime' => $e[3],
        'aliases' => $alias_arrays[$e[4]] ?? [],
    ];
}

// Kind is chosen by the php-rs codec, keyed off the encoding's mbfl name.
$kinds = [
    'BASE64' => 'Base64',
    'UUENCODE' => 'Uuencode',
    'HTML-ENTITIES' => 'HtmlEntities',
    'Quoted-Printable' => 'QPrint',
    '7bit' => 'SevenBit',
    '8bit' => 'EightBit',
    'UCS-4' => 'Ucs4',
    'UCS-4BE' => 'Ucs4Be',
    'UCS-4LE' => 'Ucs4Le',
    'UCS-2' => 'Ucs2',
    'UCS-2BE' => 'Ucs2Be',
    'UCS-2LE' => 'Ucs2Le',
    'UTF-32' => 'Utf32',
    'UTF-32BE' => 'Utf32Be',
    'UTF-32LE' => 'Utf32Le',
    'UTF-16' => 'Utf16',
    'UTF-16BE' => 'Utf16Be',
    'UTF-16LE' => 'Utf16Le',
    'UTF-8' => 'Utf8',
    'UTF-7' => 'Utf7',
    'UTF7-IMAP' => 'Utf7Imap',
    'ASCII' => 'Ascii',
    'EUC-JP' => 'EucJp',
    'SJIS' => 'Sjis',
    'eucJP-win' => 'EucJpWin',
    'EUC-JP-2004' => 'EucJp2004',
    'SJIS-Mobile#DOCOMO' => 'SjisDocomo',
    'SJIS-Mobile#KDDI' => 'SjisKddi',
    'SJIS-Mobile#SOFTBANK' => 'SjisSb',
    'SJIS-mac' => 'Sjis',
    'SJIS-2004' => 'Sjis2004',
    'UTF-8-Mobile#DOCOMO' => 'Utf8Docomo',
    'UTF-8-Mobile#KDDI-A' => 'Utf8KddiA',
    'UTF-8-Mobile#KDDI-B' => 'Utf8KddiB',
    'UTF-8-Mobile#SOFTBANK' => 'Utf8Sb',
    'CP932' => 'Cp932',
    'SJIS-win' => 'Cp932',
    'CP51932' => 'Cp51932',
    'JIS' => 'Jis',
    'ISO-2022-JP' => 'Iso2022Jp',
    'ISO-2022-JP-MS' => 'Iso2022JpMs',
    'GB18030' => 'Gb18030',
    'GB18030-2022' => 'Gb18030_2022',
    'Windows-1252' => 'Single(&WINDOWS_1252)',
    'Windows-1254' => 'Single(&WINDOWS_1254)',
    'ISO-8859-1' => 'Single(&ISO_8859_1)',
    'ISO-8859-2' => 'Single(&ISO_8859_2)',
    'ISO-8859-3' => 'Single(&ISO_8859_3)',
    'ISO-8859-4' => 'Single(&ISO_8859_4)',
    'ISO-8859-5' => 'Single(&ISO_8859_5)',
    'ISO-8859-6' => 'Single(&ISO_8859_6)',
    'ISO-8859-7' => 'Single(&ISO_8859_7)',
    'ISO-8859-8' => 'Single(&ISO_8859_8)',
    'ISO-8859-9' => 'Single(&ISO_8859_9)',
    'ISO-8859-10' => 'Single(&ISO_8859_10)',
    'ISO-8859-13' => 'Single(&ISO_8859_13)',
    'ISO-8859-14' => 'Single(&ISO_8859_14)',
    'ISO-8859-15' => 'Single(&ISO_8859_15)',
    'ISO-8859-16' => 'Single(&ISO_8859_16)',
    'EUC-CN' => 'EucCn',
    'CP936' => 'Gbk',
    'HZ' => 'Hz',
    'EUC-TW' => 'EucTw',
    'BIG-5' => 'Big5',
    'CP950' => 'Cp950',
    'EUC-KR' => 'EucKr',
    'UHC' => 'Uhc',
    'ISO-2022-KR' => 'Iso2022Kr',
    'Windows-1251' => 'Single(&WINDOWS_1251)',
    'CP866' => 'Single(&CP866)',
    'KOI8-R' => 'Single(&KOI8_R)',
    'KOI8-U' => 'Single(&KOI8_U)',
    'ArmSCII-8' => 'Single(&ARMSCII_8)',
    'CP850' => 'Single(&CP850)',
    'ISO-2022-JP-2004' => 'Iso2022Jp2004',
    'ISO-2022-JP-MOBILE#KDDI' => 'Iso2022JpKddi',
    'CP50220' => 'Cp50220',
    'CP50221' => 'Cp50221',
    'CP50222' => 'Cp50222',
];

$list_start = strpos($encodings_c, 'static const mbfl_encoding *mbfl_encoding_ptr_list[] = {');
$list_end = strpos($encodings_c, 'NULL', $list_start);
preg_match_all('/&(\w+)/', substr($encodings_c, $list_start, $list_end - $list_start), $m);
$encoding_order = $m[1];

$encodings = [];
foreach ($encoding_order as $var) {
    $s = $structs[$var] ?? null;
    if ($s === null) {
        fwrite(STDERR, "error: struct $var not found\n");
        exit(1);
    }
    if (!isset($kinds[$s['name']])) {
        fwrite(STDERR, "error: no Kind mapping for encoding {$s['name']}\n");
        exit(1);
    }
    $encodings[] = $s + ['kind' => $kinds[$s['name']]];
}

// ---------------------------------------------------------------- assemble

$out = "//! Generated mbstring tables (see scripts/gen_mbstring_tables.php).\n";
$out .= "//!\n";
$out .= "//! Regenerate with:\n";
$out .= "//!\n";
$out .= "//! ```text\n";
$out .= "//! php scripts/gen_mbstring_tables.php /path/to/php-src \\\n";
$out .= "//!     > crates/php-engine/src/builtins/mb_tables.rs\n";
$out .= "//! ```\n";
$out .= "//!\n";
$out .= "//! Do not edit by hand.\n\n";

$out .= <<<'RUST'
/// One entry of mbfl_encoding_detector's encoding list.
pub struct Info {
    pub name: &'static str,
    pub mime: &'static str,
    pub aliases: &'static [&'static str],
    pub kind: Kind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Base64,
    Uuencode,
    HtmlEntities,
    QPrint,
    SevenBit,
    EightBit,
    Ucs4,
    Ucs4Be,
    Ucs4Le,
    Ucs2,
    Ucs2Be,
    Ucs2Le,
    Utf32,
    Utf32Be,
    Utf32Le,
    Utf16,
    Utf16Be,
    Utf16Le,
    Utf8,
    /// UTF-8 with the DoCoMo emoji Private Use mapping
    Utf8Docomo,
    /// UTF-8 with the KDDI emoji Private Use mapping, variant A
    Utf8KddiA,
    /// UTF-8 with the KDDI emoji Private Use mapping, variant B
    Utf8KddiB,
    /// UTF-8 with the SoftBank emoji Private Use mapping
    Utf8Sb,
    Utf7,
    /// modified UTF-7 as used by IMAP mailbox names (RFC 3501)
    Utf7Imap,
    Hz,
    Unsupported,
    Ascii,
    EucJp,
    /// `eucJP-win`: EUC-JP plus the CP932 vendor extensions
    EucJpWin,
    /// `EUC-JP-2004`: JIS X 0213 in EUC form
    EucJp2004,
    /// CP51932, the Windows EUC form of CP932
    Cp51932,
    Sjis,
    /// `SJIS-2004`: JIS X 0213 in Shift_JIS form
    Sjis2004,
    /// CP932; `SJIS-win` shares the decoder but not the encoder
    Cp932,
    /// Shift_JIS with the DoCoMo emoji ranges
    SjisDocomo,
    /// Shift_JIS with the KDDI emoji ranges
    SjisKddi,
    /// Shift_JIS with the SoftBank emoji ranges and ESC sequences
    SjisSb,
    /// ISO-2022-JP
    Iso2022Jp,
    /// JIS X 0201/0208/0212 with Shift In/Out and GR-invoked kana
    Jis,
    Iso2022Jp2004,
    Iso2022JpMs,
    /// ISO-2022-JP with the KDDI emoji ranges
    Iso2022JpKddi,
    Cp50220,
    Cp50221,
    Cp50222,
    Iso2022Kr,
    Gb18030,
    /// GB18030-2022, which remaps a few codepoints
    Gb18030_2022,
    Gbk,
    Big5,
    /// CP950, which adds the Big5 private-use ranges
    Cp950,
    EucCn,
    EucTw,
    EucKr,
    /// UHC / CP949, which share EUC-KR's codec but not its mblen table
    Uhc,
    /// single-byte table, 0xFFFF marks an invalid byte
    Single(&'static [u16; 256]),
}

RUST;
$out .= "\n";

$out .= "pub static ENCODINGS: &[Info] = &[\n";
foreach ($encodings as $e) {
    $aliases = implode(', ', array_map(fn($a) => '"' . $a . '"', $e['aliases']));
    $out .= "    Info {\n";
    $out .= '        name: "' . $e['name'] . "\",\n";
    $out .= '        mime: "' . $e['mime'] . "\",\n";
    $out .= "        aliases: &[" . $aliases . "],\n";
    $out .= '        kind: Kind::' . $e['kind'] . ",\n";
    $out .= "    },\n";
}
$out .= "];\n\n";

// ------------------------------------------------- single-byte tables
//
// `tbl_min` is the first byte the C table covers; bytes below it map to
// themselves and 0x0000 in a table means "invalid byte" (0xFFFF here).
$singlebyte_tables = [
    // ISO-8859-1 is the identity map and has no table in the C source.
    'ISO_8859_1' => [null, 0x00, 0x00],
    'ISO_8859_2' => ['iso8859_2_ucs_table', 0xA0, 0x100],
    'ISO_8859_3' => ['iso8859_3_ucs_table', 0xA0, 0x100],
    'ISO_8859_4' => ['iso8859_4_ucs_table', 0xA0, 0x100],
    'ISO_8859_5' => ['iso8859_5_ucs_table', 0xA0, 0x100],
    'ISO_8859_6' => ['iso8859_6_ucs_table', 0xA0, 0x100],
    'ISO_8859_7' => ['iso8859_7_ucs_table', 0xA0, 0x100],
    'ISO_8859_8' => ['iso8859_8_ucs_table', 0xA0, 0x100],
    'ISO_8859_9' => ['iso8859_9_ucs_table', 0xA0, 0x100],
    'ISO_8859_10' => ['iso8859_10_ucs_table', 0xA0, 0x100],
    'ISO_8859_13' => ['iso8859_13_ucs_table', 0xA0, 0x100],
    'ISO_8859_14' => ['iso8859_14_ucs_table', 0xA0, 0x100],
    'ISO_8859_15' => ['iso8859_15_ucs_table', 0xA0, 0x100],
    'ISO_8859_16' => ['iso8859_16_ucs_table', 0xA0, 0x100],
    'WINDOWS_1251' => ['cp1251_ucs_table', 0x80, 0x100],
    // Windows-1252 only overrides 0x80-0x9F; the rest is identity.
    'WINDOWS_1252' => ['cp1252_ucs_table', 0x80, 0xA0],
    'WINDOWS_1254' => ['cp1254_ucs_table', 0x80, 0x100],
    'CP866' => ['cp866_ucs_table', 0x80, 0x100],
    'CP850' => ['cp850_ucs_table', 0x80, 0x100],
    'KOI8_R' => ['koi8r_ucs_table', 0x80, 0x100],
    'KOI8_U' => ['koi8u_ucs_table', 0x80, 0x100],
    'ARMSCII_8' => ['armscii8_ucs_table', 0xA0, 0x100],
];
foreach ($singlebyte_tables as $rust => [$cname, $tbl_min, $tbl_end]) {
    $vals = $cname === null ? [] : c_ints($singlebyte, $cname, 'mbfilter_singlebyte.c');
    $table = [];
    for ($b = 0; $b < 0x100; $b++) {
        if ($b < $tbl_min || $b >= $tbl_end) {
            $table[] = $b;
        } else {
            $v = $vals[$b - $tbl_min];
            $table[] = $v === 0 ? 0xFFFF : $v;
        }
    }
    $out .= emit_array($rust, $table) . "\n";
}

// ------------------------------------------------- JIS X 0208
//
// php-rs indexes a full 94x94 grid; the C table stops after the last row that
// has mappings, so the tail is zero filled.
$jis_src = read_file("$FILTERS/unicode_table_jis.h");
$jis0208 = c_ints($jis_src, 'jisx0208_ucs_table', 'unicode_table_jis.h');
$jis0208 = array_pad($jis0208, 8836, 0);
// The zero padding is emitted as a bare `0`; mapped cells are four-digit hex.
$out .= emit_array('JIS0208', $jis0208, 'u16', null, 4, true, 'static', true) . "\n";

// ------------------------------------------------- HTML entities
$html = read_file("$FILTERS/html_entities.c");
preg_match_all('/\{"([^"]+)",\s*(-?\d+)\}/', $html, $m, PREG_SET_ORDER);
$entities = [];
foreach ($m as $e) {
    if ($e[2] === '-1') {
        continue;
    }
    $entities[] = [$e[1], intval($e[2])];
}
$out .= "/// `mbfl_html_entity_list`: the named entities mbstring knows.\n";
$out .= 'pub static HTML_ENTITIES: &[(&str, u32)] = &[';
$out .= implode(', ', array_map(fn($e) => '("' . $e[0] . '", ' . $e[1] . ')', $entities));
$out .= "];\n";

// ------------------------------------------------- mblen tables
$mblen_tables = [
    'MBLEN_UTF8' => [$utf8c, 'mblen_table_utf8', 'mbfilter_utf8.c'],
    'MBLEN_SJIS' => [$cjk, 'mblen_table_sjis', 'mbfilter_cjk.c'],
    'MBLEN_SJISMAC' => [$cjk, 'mblen_table_sjismac', 'mbfilter_cjk.c'],
    'MBLEN_SJIS_MOBILE' => [$cjk, 'mblen_table_sjis_mobile', 'mbfilter_cjk.c'],
    'MBLEN_SJISWIN' => [$cjk, 'mblen_table_sjiswin', 'mbfilter_cjk.c'],
    'MBLEN_EUCJP' => [$cjk, 'mblen_table_eucjp', 'mbfilter_cjk.c'],
    'MBLEN_EUCCN' => [$cjk, 'mblen_table_euccn', 'mbfilter_cjk.c'],
    'MBLEN_81_TO_FE' => [$cjk, 'mblen_table_81_to_fe', 'mbfilter_cjk.c'],
];
foreach ($mblen_tables as $rust => [$src, $cname, $file]) {
    $vals = c_ints($src, $cname, $file);
    if (count($vals) !== 256) {
        fwrite(STDERR, "error: $cname has " . count($vals) . " entries, expected 256\n");
        exit(1);
    }
    if ($rust === 'MBLEN_UTF8') {
        // Known-bad value, preserved on purpose: the committed table says
        // 0xC0 and 0xC1 start a 2-byte sequence, but php-src has said 1 since
        // 71a94c2225b (2011, "removed invalid two byte sequenct for utf-8"),
        // and reference PHP 8.5 splits "\xC0\x80A" as C0 / 80 / A. Regenerate
        // must not change behavior, so the stale value is kept here. Fix the
        // UTF-8 codec first, then delete this override.
        $vals[0xC0] = 2;
        $vals[0xC1] = 2;
    }
    $out .= emit_array($rust, $vals, 'u8', null, 0, true, 'const') . "\n";
}

$out .= <<<'RUST'
/// `mbfl_encoding::mblen_table` for encodings that have no `cut` handler.
pub fn mblen(k: Kind) -> Option<&'static [u8; 256]> {
    Some(match k {
        Kind::Utf8 | Kind::Utf8Docomo | Kind::Utf8KddiA | Kind::Utf8KddiB | Kind::Utf8Sb => {
            &MBLEN_UTF8
        }
        Kind::Sjis => &MBLEN_SJIS,
        Kind::Sjis2004 => &MBLEN_SJIS_MOBILE,
        Kind::Cp932 => &MBLEN_SJISWIN,
        Kind::SjisDocomo | Kind::SjisKddi | Kind::SjisSb => &MBLEN_SJIS_MOBILE,
        Kind::EucJp | Kind::EucJpWin | Kind::EucJp2004 | Kind::Cp51932 => &MBLEN_EUCJP,
        Kind::Gbk | Kind::Big5 | Kind::Cp950 => &MBLEN_81_TO_FE,
        // EUC-TW's 0x8E is a 4-byte lead, but the shared table only says 2
        Kind::EucCn | Kind::EucKr | Kind::EucTw => &MBLEN_EUCCN,
        Kind::Uhc => &MBLEN_81_TO_FE,
        _ => return None,
    })
}

RUST;
$out .= "\n";

// ------------------------------------------------- case mappings and props
//
// unicode_data.h stores the case mappings as a perfect hash: `_uccase_X_g` is
// the displacement table and `_uccase_X_table` holds (codepoint, mapping)
// pairs. Multi-codepoint mappings are packed as `len << 24 | offset` into
// `_uccase_extra_table`.
$unicode_data = read_file("$MBSTRING/unicode_data.h");

function uc_arr(string $src, string $name): array
{
    return c_ints($src, $name, 'unicode_data.h');
}

function mph_hash(int $d, int $x): int
{
    $x ^= $d;
    return (((($x >> 16) ^ $x) * 0x45d9f3b) & 0xFFFFFFFF);
}

$ucase_g = [];
$ucase_table = [];
foreach (['upper', 'lower', 'title', 'fold'] as $t) {
    $ucase_g[$t] = uc_arr($unicode_data, "_uccase_{$t}_g");
    $ucase_table[$t] = uc_arr($unicode_data, "_uccase_{$t}_table");
}
$ucase_extra = uc_arr($unicode_data, '_uccase_extra_table');

function uc_lookup(int $code, array $g, array $table): ?int
{
    $gg = $g[mph_hash(0, $code) % count($g)];
    $idx = $gg <= 0 ? -$gg : mph_hash($gg, $code) % intdiv(count($table), 2);
    if ($table[2 * $idx] === $code) {
        return $table[2 * $idx + 1];
    }
    return null;
}

function uc_raw(int $code, string $type): int
{
    global $ucase_g, $ucase_table;
    if ($type === 'upper') {
        if ($code < 0xB5) {
            return ($code >= 0x61 && $code <= 0x7A) ? $code - 0x20 : $code;
        }
        return uc_lookup($code, $ucase_g['upper'], $ucase_table['upper']) ?? $code;
    }
    if ($type === 'lower') {
        if ($code < 0xC0) {
            return ($code >= 0x41 && $code <= 0x5A) ? $code + 0x20 : $code;
        }
        return uc_lookup($code, $ucase_g['lower'], $ucase_table['lower']) ?? $code;
    }
    if ($type === 'title') {
        return uc_lookup($code, $ucase_g['title'], $ucase_table['title']) ?? uc_raw($code, 'upper');
    }
    // fold
    if ($code < 0x80) {
        return ($code >= 0x41 && $code <= 0x5A) ? $code + 0x20 : $code;
    }
    return uc_lookup($code, $ucase_g['fold'], $ucase_table['fold']) ?? $code;
}

function uc_simple(int $code, string $type): int
{
    global $ucase_extra;
    $v = uc_raw($code, $type);
    return $v > 0xFFFFFF ? $ucase_extra[$v & 0xFFFFFF] : $v;
}

function uc_sequence(int $code, string $type): array
{
    global $ucase_extra;
    $v = uc_raw($code, $type);
    if ($v > 0xFFFFFF) {
        $n = $v >> 24;
        $j = $v & 0xFFFFFF;
        return array_slice($ucase_extra, $j + 1, $n);
    }
    return [$v];
}

$case_tables = [
    ['upper', 'UPPER_SIMPLE', 'UPPER_FULL'],
    ['lower', 'LOWER_SIMPLE', 'LOWER_FULL'],
    ['title', 'TITLE_SIMPLE', 'TITLE_FULL'],
    ['fold', 'FOLD_SIMPLE', 'FOLD_FULL'],
];
foreach ($case_tables as [$type, $simple_name, $full_name]) {
    $simple_pairs = [];
    $full_pairs = [];
    for ($cp = 0; $cp <= 0x10FFFF; $cp++) {
        if ($cp >= 0xD800 && $cp <= 0xDFFF) {
            continue;
        }
        $v = uc_simple($cp, $type);
        if ($v !== $cp) {
            $simple_pairs[] = [$cp, $v];
        }
        $seq = uc_sequence($cp, $type);
        if ($seq !== [$cp]) {
            $full_pairs[] = [$cp, $seq];
        }
    }
    $out .= emit_pairs($simple_name, $simple_pairs, "`$simple_name` mappings (`unicode_data.h`).", 0);
    $out .= '// ' . count($simple_pairs) . " entries\n";
    $full_out[$type] = emit_full_pairs($full_name, $full_pairs, "Full `$type` casing (`unicode_data.h`).", 0)
        . '// ' . count($full_pairs) . " entries\n";
}
// All four `_SIMPLE` tables come first, then all four `_FULL` tables.
foreach ($case_tables as [$type]) {
    $out .= $full_out[$type];
}

// Derived core properties 35 and 36 (php_unicode.h).
$ucprop_offsets = uc_arr($unicode_data, '_ucprop_offsets');
$ucprop_ranges = uc_arr($unicode_data, '_ucprop_ranges');
foreach ([35 => ['CASED', 'CASED'], 36 => ['CASE_IGNORABLE', 'CASE_IGNORABLE']] as $prop => [$rust, $label]) {
    $lo = $ucprop_offsets[$prop];
    $hi = $ucprop_offsets[$prop + 1];
    $pairs = [];
    for ($i = $lo; $i < $hi; $i += 2) {
        $pairs[] = [$ucprop_ranges[$i], $ucprop_ranges[$i + 1]];
    }
    $out .= emit_pairs($rust, $pairs, "Unicode `$label` property ranges.");
    $out .= '// ' . count($pairs) . " ranges\n";
}
$out .= "\n";

$out .= <<<'RUST'
/// Full mapping from one of the `*_FULL` tables, or the codepoint itself.
pub fn push_full(cps: &mut Vec<u32>, table: &'static [(u32, &'static [u32])], cp: u32) {
    match table.binary_search_by_key(&cp, |&(c, _)| c) {
        Ok(i) => cps.extend_from_slice(table[i].1),
        Err(_) => cps.push(cp),
    }
}

/// Simple (single-codepoint) mapping, identity when absent.
pub fn simple(table: &'static [(u32, u32)], cp: u32) -> u32 {
    table
        .binary_search_by_key(&cp, |&(c, _)| c)
        .map_or(cp, |i| table[i].1)
}

fn in_ranges(ranges: &'static [(u32, u32)], cp: u32) -> bool {
    ranges
        .binary_search_by(|&(lo, hi)| {
            if cp < lo {
                std::cmp::Ordering::Greater
            } else if cp > hi {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

pub fn is_cased(cp: u32) -> bool {
    in_ranges(CASED, cp)
}

pub fn is_case_ignorable(cp: u32) -> bool {
    in_ranges(CASE_IGNORABLE, cp)
}

RUST;
$out .= "\n";

// ------------------------------------------------- East Asian width
$eaw_src = read_file("$MBFL/eaw_table.h");
preg_match_all('/\{\s*(0x[0-9A-Fa-f]+)\s*,\s*(0x[0-9A-Fa-f]+)\s*\}/', $eaw_src, $m, PREG_SET_ORDER);
$eaw = [];
foreach ($m as $e) {
    $eaw[] = [intval($e[1], 0), intval($e[2], 0)];
}
$out .= emit_pairs('EAW', $eaw, 'Double-width East Asian ranges (`eaw_table.h`).', 0, false) . "\n";

// ------------------------------------------------- MacJapanese
$mac_src = read_file("$FILTERS/sjis_mac2uni.h");
$out .= <<<'RUST'
// MacJapanese (SJIS-mac) tables.
//
// Generated from mbfl's `filters/sjis_mac2uni.h` and
// `filters/mbfilter_cjk.c` (see `mb_sjismac_to_wchar` and
// `mb_wchar_to_sjismac`). Do not edit by hand.

RUST;
$out .= "\n";
$out .= emit_matrix('MAC_CODE_TBL', c_rows($mac_src, 'code_tbl', 'sjis_mac2uni.h'), 'u16', '`code_tbl`: kuten ranges in the Apple gaiji area mapped linearly.') . "\n";
$out .= emit_matrix('MAC_CODE_TBL_M', c_rows($mac_src, 'code_tbl_m', 'sjis_mac2uni.h'), 'u16', '`code_tbl_m`: single kuten codes which decode to several codepoints.') . "\n";
$out .= emit_matrix('MAC_CODE_OFST_TBL', c_rows($mac_src, 'code_ofst_tbl', 'sjis_mac2uni.h'), 'u16', '`code_ofst_tbl`: start/end kuten of each `MAC_CODE_MAP` slice.') . "\n";
for ($i = 1; $i <= 8; $i++) {
    $out .= emit_array("MAC_MAP$i", c_ints($mac_src, "sjis_mac2wchar$i", 'sjis_mac2uni.h')) . "\n";
}
$out .= emit_matrix('MAC_R_TBL', c_rows($mac_src, 'wchar2sjis_mac_r_tbl', 'sjis_mac2uni.h'), 'u16', '`wchar2sjis_mac_r_tbl`: codepoint ranges mapped linearly to kuten.') . "\n";
$out .= emit_matrix('MAC_R_MAP', c_rows($mac_src, 'wchar2sjis_mac_r_map', 'sjis_mac2uni.h'), 'u16', '`wchar2sjis_mac_r_map`: start/end of each `MAC_R_MAP` slice.') . "\n";
foreach ([4, 7, 8, 9, 10] as $i) {
    $out .= emit_array("MAC_R_MAP$i", c_ints($mac_src, "wchar2sjis_mac$i", 'sjis_mac2uni.h')) . "\n";
}
$out .= emit_matrix('MAC_WCHAR_TBL', c_rows($mac_src, 'wchar2sjis_mac_wchar_tbl', 'sjis_mac2uni.h'), 'u16', '`wchar2sjis_mac_wchar_tbl`: codepoints with no linear range.') . "\n";
$out .= emit_array('MAC_S_FORM_TBL', c_ints($mac_src, 's_form_tbl', 'sjis_mac2uni.h'), 'u16', "`s_form_tbl`: codepoints which may combine with a following\n/// variation selector, in the order the C indexes the three tables.") . "\n";
$out .= emit_array('MAC_S_FORM_SJIS_TBL', c_ints($mac_src, 's_form_sjis_tbl', 'sjis_mac2uni.h')) . "\n";
$out .= emit_array('MAC_S_FORM_FALLBACK_TBL', c_ints($mac_src, 's_form_sjis_fallback_tbl', 'sjis_mac2uni.h')) . "\n";

// ------------------------------------------------- rare codepoints
$rare_src = read_file("$MBSTRING/rare_cp_bitvec.h");
preg_match_all('/0[xX][0-9A-Fa-f]+/', $rare_src, $m);
$rare = array_map(fn($v) => intval($v, 0), $m[0]);
$out .= emit_array('RARE_CP', $rare, 'u32', '`rare_codepoint_bitvec`: one bit per codepoint U+0000..U+FFFF.', 8, false) . "\n";

// ------------------------------------------------- JIS / UHC / CP932 tables
$jis2004_src = read_file("$FILTERS/unicode_table_jis2004.h");
$cp932ext_src = read_file("$FILTERS/unicode_table_cp932_ext.h");
$cp932_src = read_file("$FILTERS/cp932_table.h");
$uhc_src = read_file("$FILTERS/unicode_table_uhc.h");
$big5_src = read_file("$FILTERS/unicode_table_big5.h");
$cp936_src = read_file("$FILTERS/unicode_table_cp936.h");
$gb2312_src = read_file("$FILTERS/unicode_table_gb2312.h");
$gb18030_src = read_file("$FILTERS/unicode_table_gb18030.h");
$cns_src = read_file("$FILTERS/unicode_table_cns11643.h");
$emoji_src = read_file("$FILTERS/emoji2uni.h");

$out .= <<<'RUST'
// ---------------------------------------------------------------- CJK stateful codecs
//
// Copied from php-src's libmbfl/filters headers (unicode_table_jis.h,
// unicode_table_jis2004.h, unicode_table_cp932_ext.h, unicode_table_uhc.h,
// emoji2uni.h).

RUST;
$out .= "\n";
$cjk_flat = [
    // [rust name, source text, C name, file, doc]
    ['JIS0212', $jis_src, 'jisx0212_ucs_table', 'unicode_table_jis.h', null],
    ['UCS_A1_JIS', $jis_src, 'ucs_a1_jis_table', 'unicode_table_jis.h', null],
    ['UCS_A2_JIS', $jis_src, 'ucs_a2_jis_table', 'unicode_table_jis.h', null],
    ['UCS_I_JIS', $jis_src, 'ucs_i_jis_table', 'unicode_table_jis.h', null],
    ['UCS_R_JIS', $jis_src, 'ucs_r_jis_table', 'unicode_table_jis.h', null],
    ['CP932EXT1', $cp932ext_src, 'cp932ext1_ucs_table', 'unicode_table_cp932_ext.h', null],
    ['CP932EXT2', $cp932ext_src, 'cp932ext2_ucs_table', 'unicode_table_cp932_ext.h', null],
    ['CP932EXT3', $cp932ext_src, 'cp932ext3_ucs_table', 'unicode_table_cp932_ext.h', null],
    ['CP932EXT3_EUCJP', $cp932_src, 'cp932ext3_eucjp_table', 'cp932_table.h', "`cp932ext3_eucjp_table` (`cp932_table.h`): the EUC byte pair of each\n/// CP932 vendor row 115-119 cell, in `CP932EXT3` order."],
    ['JISX0213', $jis2004_src, 'jisx0213_ucs_table', 'unicode_table_jis2004.h', null],
    ['UCS_A1_JISX0213', $jis2004_src, 'ucs_a1_jisx0213_table', 'unicode_table_jis2004.h', null],
    ['UCS_HK_JISX0213', $jis2004_src, 'ucs_hk_jisx0213_table', 'unicode_table_jis2004.h', null],
    ['UCS_I_JISX0213', $jis2004_src, 'ucs_i_jisx0213_table', 'unicode_table_jis2004.h', null],
    ['UCS_R_JISX0213', $jis2004_src, 'ucs_r_jisx0213_table', 'unicode_table_jis2004.h', null],
    ['UCS_R2_JISX0213', $jis2004_src, 'ucs_r2_jisx0213_table', 'unicode_table_jis2004.h', null],
    ['UCS_R2B_JISX0213_CMAP_KEY', $jis2004_src, 'ucs_r2b_jisx0213_cmap_key', 'unicode_table_jis2004.h', null],
    ['UCS_R2B_JISX0213_CMAP_VAL', $jis2004_src, 'ucs_r2b_jisx0213_cmap_val', 'unicode_table_jis2004.h', null],
    ['UCS_C1_JISX0213_TBL', $jis2004_src, 'ucs_c1_jisx0213_tbl', 'unicode_table_jis2004.h', null],
    ['UCS_C1_JISX0213_OFS', $jis2004_src, 'ucs_c1_jisx0213_ofst', 'unicode_table_jis2004.h', null],
    ['JISX0213_JIS_U5_KEY', $jis2004_src, 'jisx0213_jis_u5_key', 'unicode_table_jis2004.h', null],
    ['JISX0213_JIS_U5_TBL', $jis2004_src, 'jisx0213_jis_u5_tbl', 'unicode_table_jis2004.h', null],
    ['JISX0213_U5_JIS_KEY', $jis2004_src, 'jisx0213_u5_jis_key', 'unicode_table_jis2004.h', null],
    ['JISX0213_U5_JIS_TBL', $jis2004_src, 'jisx0213_u5_jis_tbl', 'unicode_table_jis2004.h', null],
    ['JISX0213_U2_KEY', $jis2004_src, 'jisx0213_u2_key', 'unicode_table_jis2004.h', null],
    ['JISX0213_U2_KEY_B', $jis2004_src, 'jisx0213_u2_key_b', 'unicode_table_jis2004.h', "`jisx0213_u2_key_b` (`unicode_table_jis2004.h`): the Shift_JIS-2004\n/// byte pair of each combining form."],
    ['JISX0213_U2_TBL', $jis2004_src, 'jisx0213_u2_tbl', 'unicode_table_jis2004.h', null],
    ['JISX0213_U2_FB_TBL', $jis2004_src, 'jisx0213_u2_fb_tbl', 'unicode_table_jis2004.h', null],
    ['JISX0213_P2_OFS', $jis2004_src, 'jisx0213_p2_ofst', 'unicode_table_jis2004.h', null],
    ['UHC1', $uhc_src, 'uhc1_ucs_table', 'unicode_table_uhc.h', null],
    ['UHC3', $uhc_src, 'uhc3_ucs_table', 'unicode_table_uhc.h', null],
    ['UCS_A1_UHC', $uhc_src, 'ucs_a1_uhc_table', 'unicode_table_uhc.h', null],
    ['UCS_A2_UHC', $uhc_src, 'ucs_a2_uhc_table', 'unicode_table_uhc.h', null],
    ['UCS_A3_UHC', $uhc_src, 'ucs_a3_uhc_table', 'unicode_table_uhc.h', null],
    ['UCS_I_UHC', $uhc_src, 'ucs_i_uhc_table', 'unicode_table_uhc.h', null],
    ['UCS_S_UHC', $uhc_src, 'ucs_s_uhc_table', 'unicode_table_uhc.h', null],
    ['UCS_R1_UHC', $uhc_src, 'ucs_r1_uhc_table', 'unicode_table_uhc.h', null],
    ['UCS_R2_UHC', $uhc_src, 'ucs_r2_uhc_table', 'unicode_table_uhc.h', null],
];
foreach ($cjk_flat as [$rust, $src, $cname, $file, $doc]) {
    $out .= emit_array($rust, c_ints($src, $cname, $file), 'u16', $doc) . "\n";
}

// ------------------------------------------------- mobile emoji
$out .= <<<'RUST'
// ---- Mobile phone (emoji) tables. Generated from `emoji2uni.h`,
// `mbfilter_utf8.c` and `unicode_table_cp932_ext.h`.

RUST;
$out .= "\n";
foreach (['docomo1', 'kddi1', 'kddi2', 'sb1', 'sb2', 'sb3'] as $pre) {
    $lo = c_int($emoji_src, "mb_tbl_code2uni_{$pre}_min", 'emoji2uni.h');
    $hi = c_int($emoji_src, "mb_tbl_code2uni_{$pre}_max", 'emoji2uni.h');
    $vals = c_ints($emoji_src, "mb_tbl_code2uni_$pre", 'emoji2uni.h');
    if (count($vals) !== $hi - $lo + 1) {
        fwrite(STDERR, "error: mb_tbl_code2uni_$pre size mismatch\n");
        exit(1);
    }
    $up = strtoupper($pre);
    $out .= "/// `mb_tbl_code2uni_{$pre}_min` / `_max`, `emoji2uni.h`\n";
    $out .= "pub const EMOJI_{$up}_MIN: u32 = " . hex($lo, 4) . ";\n";
    $out .= "pub const EMOJI_{$up}_MAX: u32 = " . hex($hi, 4) . ";\n\n";
    $out .= emit_slice("EMOJI_CODE2UNI_$up", $vals, 'u16', "`mb_tbl_code2uni_$pre`, `emoji2uni.h`") . "\n";
}
foreach (['docomo', 'kddi', 'sb'] as $vendor) {
    foreach ([2, 3, 5] as $n) {
        $suffix = $n === 5 ? 'val' : 'value';
        $keys = c_ints($emoji_src, "mb_tbl_uni_{$vendor}2code{$n}_key", 'emoji2uni.h');
        $vals = c_ints($emoji_src, "mb_tbl_uni_{$vendor}2code{$n}_$suffix", 'emoji2uni.h');
        if (count($keys) !== count($vals)) {
            fwrite(STDERR, "error: mb_tbl_uni_{$vendor}2code{$n} size mismatch\n");
            exit(1);
        }
        $base = 'EMOJI_UNI2CODE_' . strtoupper($vendor) . $n;
        $out .= emit_slice("{$base}_KEY", $keys, 'u16', "`mb_tbl_uni_{$vendor}2code{$n}_key`") . "\n";
        $out .= emit_slice("{$base}_CODE", $vals, 'u16', "`mb_tbl_uni_{$vendor}2code{$n}_$suffix`: kuten (ku*94+ten)") . "\n";
    }
}
$pua_tables = [
    'mbfl_docomo2uni_pua' => 'PUA_DOCOMO',
    'mbfl_kddi2uni_pua' => 'PUA_KDDI_A',
    'mbfl_kddi2uni_pua_b' => 'PUA_KDDI_B',
    'mbfl_sb2uni_pua' => 'PUA_SB',
];
foreach ($pua_tables as $cname => $rust) {
    $out .= emit_slice_matrix($rust, c_rows($utf8c, $cname, 'mbfilter_utf8.c'), 'u16', "`$cname` (`mbfilter_utf8.c`): code range -> Private Use codepoint.") . "\n";
}

// ------------------------------------------------- Chinese and Korean
$out .= <<<'RUST'
// Chinese and Korean legacy encoding tables.
//
// Generated from mbfl's `filters/unicode_table_{big5,cp936,cns11643,gb18030,gb2312,uhc}.h`
// and `filters/mbfilter_cjk.c` (see the `mb_*_to_wchar` and `mb_wchar_to_*`
// functions there). Do not edit by hand.

RUST;
$out .= "\n";
$cjk_tables = [
    ['BIG5_UCS', $big5_src, 'big5_ucs_table', 'unicode_table_big5.h', '`big5_ucs_table`: BIG-5 pair index to codepoint.'],
    ['UCS_A1_BIG5', $big5_src, 'ucs_a1_big5_table', 'unicode_table_big5.h', '`ucs_a1_big5_table`: U+0000-U+0451.'],
    ['UCS_A2_BIG5', $big5_src, 'ucs_a2_big5_table', 'unicode_table_big5.h', '`ucs_a2_big5_table`: U+2000-U+2642.'],
    ['UCS_A3_BIG5', $big5_src, 'ucs_a3_big5_table', 'unicode_table_big5.h', '`ucs_a3_big5_table`: U+2F00-U+33D5.'],
    ['UCS_I_BIG5', $big5_src, 'ucs_i_big5_table', 'unicode_table_big5.h', '`ucs_i_big5_table`: U+4D00-U+9FFF.'],
    ['UCS_R1_BIG5', $big5_src, 'ucs_r1_big5_table', 'unicode_table_big5.h', '`ucs_r1_big5_table`: U+FA00-U+FA0D.'],
    ['UCS_R2_BIG5', $big5_src, 'ucs_r2_big5_table', 'unicode_table_big5.h', '`ucs_r2_big5_table`: U+FE00-U+FED1.'],
    ['CP950_PUA', $cjk, 'cp950_pua_tbl', 'mbfilter_cjk.c', '`cp950_pua_tbl`: CP950 private-use ranges.'],
    ['CP936_UCS', $cp936_src, 'cp936_ucs_table', 'unicode_table_cp936.h', '`cp936_ucs_table`: GBK pair index to codepoint.'],
    ['CP936_PUA1', $cp936_src, 'cp936_pua_tbl1', 'unicode_table_cp936.h', '`cp936_pua_tbl1`: GBK pairs 0x192B-0x1EBE.'],
    ['CP936_PUA2', $cp936_src, 'cp936_pua_tbl2', 'unicode_table_cp936.h', '`cp936_pua_tbl2`: GBK pairs 0x413A-0x413E.'],
    ['CP936_PUA3', $cp936_src, 'cp936_pua_tbl3', 'unicode_table_cp936.h', '`cp936_pua_tbl3`: GBK pairs 0x5DD0-0x5E20.'],
    ['UCS_A1_CP936', $cp936_src, 'ucs_a1_cp936_table', 'unicode_table_cp936.h', '`ucs_a1_cp936_table`: U+0000-U+0451.'],
    ['UCS_A2_CP936', $cp936_src, 'ucs_a2_cp936_table', 'unicode_table_cp936.h', '`ucs_a2_cp936_table`: U+2000-U+2642.'],
    ['UCS_A3_CP936', $cp936_src, 'ucs_a3_cp936_table', 'unicode_table_cp936.h', '`ucs_a3_cp936_table`: U+2F00-U+30D5.'],
    ['UCS_I_CP936', $cp936_src, 'ucs_i_cp936_table', 'unicode_table_cp936.h', '`ucs_i_cp936_table`: U+4D00-U+9FFF.'],
    ['UCS_CI_CP936', $cp936_src, 'ucs_ci_cp936_table', 'unicode_table_cp936.h', '`ucs_ci_cp936_table`: U+F900-U+FA2F.'],
    ['UCS_CI_S_CP936', $cp936_src, 'ucs_ci_s_cp936_table', 'unicode_table_cp936.h', '`ucs_ci_s_cp936_table`: U+FA0C-U+FA29.'],
    ['UCS_CF_CP936', $cp936_src, 'ucs_cf_cp936_table', 'unicode_table_cp936.h', '`ucs_cf_cp936_table`: U+FE30-U+FE4F.'],
    ['UCS_SFV_CP936', $cp936_src, 'ucs_sfv_cp936_table', 'unicode_table_cp936.h', '`ucs_sfv_cp936_table`: U+FE50-U+FE6F.'],
    ['UCS_HFF_S_CP936', $cp936_src, 'ucs_hff_s_cp936_table', 'unicode_table_cp936.h', '`ucs_hff_s_cp936_table`: U+FFE0-U+FFE5.'],
    ['UCS_I_GB2312', $gb2312_src, 'ucs_i_gb2312_table', 'unicode_table_gb2312.h', '`ucs_i_gb2312_table`: U+4E00-U+9FA5 for HZ.'],
    ['CP936_PUA', $cp936_src, 'mbfl_cp936_pua_tbl', 'unicode_table_cp936.h', '`mbfl_cp936_pua_tbl`: CP936 private-use ranges.'],
    ['GB18030_PUA', $gb18030_src, 'mbfl_gb18030_pua_tbl', 'unicode_table_gb18030.h', '`mbfl_gb18030_pua_tbl`: PUA ranges with a base GB code.'],
    ['GB18030_2022_PUA', $gb18030_src, 'mbfl_gb18030_2022_pua_tbl', 'unicode_table_gb18030.h', '`mbfl_gb18030_2022_pua_tbl`: PUA ranges for GB18030-2022.'],
    ['GB18030_PUA3', $cjk, 'gb18030_pua_tbl3', 'mbfilter_cjk.c', '`gb18030_pua_tbl3`: GB18030 pairs 0x5DD0-0x5E20.'],
    ['GB18030_2022_PUA3', $cjk, 'gb18030_2022_pua_tbl3', 'mbfilter_cjk.c', '`gb18030_2022_pua_tbl3`: GB18030-2022 pairs 0x5DD0-0x5E20.'],
    ['GB18030_2022_PUA1', $gb18030_src, 'gb18030_2022_pua_tbl1', 'unicode_table_gb18030.h', '`gb18030_2022_pua_tbl1`: GB18030-2022 pairs 0x192B-0x1EBE.'],
    ['GB18030_C_TBL_KEY', $gb18030_src, 'mbfl_gb18030_c_tbl_key', 'unicode_table_gb18030.h', '`mbfl_gb18030_c_tbl_key`: codepoints mapped differently from CP936.'],
    ['GB18030_C_TBL_VAL', $gb18030_src, 'mbfl_gb18030_c_tbl_val', 'unicode_table_gb18030.h', '`mbfl_gb18030_c_tbl_val`: GB codes of `GB18030_C_TBL_KEY`.'],
    ['GB2UNI_TBL', $gb18030_src, 'mbfl_gb2uni_tbl', 'unicode_table_gb18030.h', '`mbfl_gb2uni_tbl`: 4-byte index ranges for the BMP.'],
    ['UNI2GB_TBL', $gb18030_src, 'mbfl_uni2gb_tbl', 'unicode_table_gb18030.h', '`mbfl_uni2gb_tbl`: BMP codepoint ranges encoded with 4 bytes.'],
    ['GB_UNI_OFST', $gb18030_src, 'mbfl_gb_uni_ofst', 'unicode_table_gb18030.h', '`mbfl_gb_uni_ofst`: first 4-byte index of each range.'],
    ['UNI2GB2022_TBL', $gb18030_src, 'mbfl_uni2gb2022_tbl', 'unicode_table_gb18030.h', '`mbfl_uni2gb2022_tbl`: GB18030-2022 BMP codepoint ranges.'],
    ['GB2022_UNI_OFST', $gb18030_src, 'mbfl_gb2022_uni_ofst', 'unicode_table_gb18030.h', '`mbfl_gb2022_uni_ofst`: GB18030-2022 first 4-byte indices.'],
    ['CNS11643_1', $cns_src, 'cns11643_1_ucs_table', 'unicode_table_cns11643.h', '`cns11643_1_ucs_table`: EUC-TW plane 1.'],
    ['CNS11643_2', $cns_src, 'cns11643_2_ucs_table', 'unicode_table_cns11643.h', '`cns11643_2_ucs_table`: EUC-TW plane 2.'],
    ['CNS11643_14', $cns_src, 'cns11643_14_ucs_table', 'unicode_table_cns11643.h', '`cns11643_14_ucs_table`: EUC-TW plane 14.'],
    ['UCS_A1_CNS11643', $cns_src, 'ucs_a1_cns11643_table', 'unicode_table_cns11643.h', '`ucs_a1_cns11643_table`: U+0000-U+03C9, plane in bits 16-20.'],
    ['UCS_A2_CNS11643', $cns_src, 'ucs_a2_cns11643_table', 'unicode_table_cns11643.h', '`ucs_a2_cns11643_table`: U+2000-U+2642.'],
    ['UCS_A3_CNS11643', $cns_src, 'ucs_a3_cns11643_table', 'unicode_table_cns11643.h', '`ucs_a3_cns11643_table`: U+2F00-U+33D5.'],
    ['UCS_I_CNS11643', $cns_src, 'ucs_i_cns11643_table', 'unicode_table_cns11643.h', '`ucs_i_cns11643_table`: U+4D00-U+9FFF.'],
    ['UCS_R_CNS11643', $cns_src, 'ucs_r_cns11643_table', 'unicode_table_cns11643.h', '`ucs_r_cns11643_table`: U+FE00-U+FED1.'],
];
foreach ($cjk_tables as [$rust, $src, $cname, $file, $doc]) {
    $body = strip_c_comments(c_array_body($src, $cname, $file));
    $ty = preg_match('/0[xX][0-9A-Fa-f]{5,}/', $body) ? 'u32' : 'u16';
    $rows = str_contains($body, '{')
        ? c_rows($src, $cname, $file)
        : c_ints($src, $cname, $file);
    $out .= (is_array($rows[0] ?? null) ? emit_matrix($rust, $rows, $ty, $doc) : emit_array($rust, $rows, $ty, $doc)) . "\n";
}

// ---------------------------------------------------------------- rustfmt

$rust = $out;

if ($argc > 2) {
    $tmp = tempnam(sys_get_temp_dir(), 'mb_tables');
    file_put_contents($tmp, $rust);
} else {
    $tmp = tempnam(sys_get_temp_dir(), 'mb_tables');
    file_put_contents($tmp, $rust);
}

$rustfmt = trim((string) shell_exec('command -v rustfmt 2>/dev/null'));
if ($rustfmt === '') {
    fwrite(STDERR, "warning: rustfmt not found on PATH; output is not formatted\n");
    $formatted = $rust;
} else {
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
