<?php
// requires: mbstring
foreach (['UTF-8', 'utf-8', 'uTf-8', 'Utf8', 'asCII', '8BiT', 'Iso-8859-1', 'US-ASCII', 'binary'] as $enc) {
    echo $enc, "\n";
    foreach (["A\0B", "\x80", "\xc0\xaf", "\xe0\x80\xaf", "\xed\xa0\x80", "\xf4\x90\x80\x80",
              "\xe2\x82", "\xf0\x9f\x92", "\xf0\x90!\x80", "\xf4\x8f\xbf\xbf", "é中😀"] as $s) {
        var_dump(mb_strlen($s, $enc), mb_check_encoding($s, $enc), mb_strlen($s, $enc));
    }
}
foreach ([7, 8, 15, 16, 31, 32, 63, 64, 127] as $n) {
    $s = str_repeat('a', $n) . "😀\0é";
    var_dump(mb_check_encoding($s, 'uTf8'), mb_strlen($s, 'UTF-8'), bin2hex(mb_substr($s, -3, 2, 'utf-8')));
    $s[$n + 2] = '!';
    var_dump(mb_strlen($s, 'UTF8'), mb_check_encoding($s, 'UTF-8'));
}
var_dump(mb_check_encoding("é", "uTf-8\0suffix"), mb_strlen("é", "uTf-8\0suffix"));
foreach (['', "\0UTF-8", 'utf_8', 'UTF-8 ', '8bits', 'ISO-8859-10x'] as $enc) {
    try {
        mb_check_encoding('abc', $enc);
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}
// CP950 private-use leads below the first Big5 row use their own mapping.
foreach (["\x81\x40", "\x8d\xfe", "\x8e\x40", "\xa0\xfe", "\xa1\x40"] as $s) {
    var_dump(mb_strlen($s, 'CP950'), mb_check_encoding($s, 'cp950'),
        bin2hex(mb_convert_encoding($s, 'UTF-8', 'CP950')));
}
