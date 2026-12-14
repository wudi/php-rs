<?php
// requires: mbstring
$inputs = [
    '', "abc\0def", "\xEF\xBB\xBFΣ中文😀", "e\u{0301}🌏K",
    "\xC0\x80", "\xE0\x80\x80", "\xED\xA0\x80", "\xF4\x90\x80\x80",
    "\xF0\x9F\x92", "\xE2\x82", "\xC2", "\x80", "x\xF1\x80!y",
    str_repeat('a', 15) . "\xF0\x90\x80", str_repeat("Σ😀", 1024),
];
foreach ($inputs as $text) {
    $length = mb_strlen($text, 'UTF-8');
    var_dump($length, mb_check_encoding($text, 'UTF-8'), mb_strlen($text, 'UTF-8'));
    foreach ([[0, 0], [1, 2], [-2, null], [0, -1], [-4, -1], [1, PHP_INT_MAX], [PHP_INT_MAX, 1]] as [$start, $len]) {
        $part = mb_substr($text, $start, $len, 'UTF-8');
        echo strlen($part), ' ', bin2hex(substr($part, 0, 12)), "\n";
    }
}
foreach (['none', 'long', 'entity', 0xFFFD] as $mode) {
    mb_substitute_character($mode);
    echo bin2hex(mb_substr("a\xC0\x80b\xF0\x9F", 1, null, 'UTF-8')), "\n";
}
var_dump(mb_str_pad("😀", 10, "aΣ中🌏", STR_PAD_BOTH, 'UTF-8'));
var_dump(mb_check_encoding(['ok' => ['a', '中文']], 'UTF-8'));
var_dump(mb_check_encoding(["\xED\xA0\x80" => 'abc'], 'UTF-8'));
var_dump(mb_strlen("a\x00b\x00", 'UTF-16LE'), mb_substr("a\x00b\x00", 1, 1, 'UTF-16LE'));

$s = str_repeat("Σ😀", 4);
$copy = $s;
var_dump(mb_check_encoding($s, 'UTF-8'), mb_strlen($copy, 'utf8'));
$copy[0] = "\xff";
var_dump(mb_check_encoding($copy, 'UTF-8'), mb_strlen($copy, 'UTF-8'));
var_dump(mb_check_encoding($s, 'UTF-8'), mb_strlen($s, 'UTF-8'));
$s[1] = "\xff";
var_dump(mb_check_encoding($s, 'UTF-8'), mb_strlen($s, 'UTF-8'));
$t = str_repeat('a', 8);
var_dump(mb_check_encoding($t));
$t .= "\xF0\x90";
var_dump(mb_check_encoding($t), mb_strlen($t));
$enc = mb_internal_encoding();
foreach (['UTF-8', 'UTF-16LE', 'ISO-8859-1', 'UTF-8'] as $name) {
    mb_internal_encoding($name);
    foreach (["AΣ😀", "x\xff", "ab\0c"] as $v) {
        var_dump(mb_check_encoding($v), mb_strlen($v), mb_check_encoding($v, 'UTF-8'), mb_strlen($v, 'UTF-8'));
    }
}
mb_internal_encoding($enc);
foreach (['mb_strlen', 'mb_check_encoding'] as $func) {
    try {
        $func("ab", 'no-such-encoding');
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}
foreach (['UTF-16BE', 'UTF-16LE', 'UTF-16'] as $encoding) {
    $text = mb_convert_encoding("A😀Σ", $encoding, 'UTF-8');
    foreach ([$text, $text . "\0"] as $bytes) {
        var_dump(mb_strlen($bytes, $encoding));
        echo bin2hex(mb_substr($bytes, 1, 1, $encoding)), "\n";
        echo bin2hex(mb_substr($bytes, -2, 1, $encoding)), "\n";
    }
}
$converted = mb_strtoupper(str_repeat('z', 3), 'UTF-8');
$converted[1] = "\xff";
var_dump(mb_check_encoding($converted, 'UTF-8'), mb_strlen($converted, 'UTF-8'));
