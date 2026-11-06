<?php
// requires: mbstring
// encoding names stop at a NUL byte for the "valid encoding" checks but not
// for the INI handlers, which report at the full length (GHSA-74r9-qxhc-fx53)
$n = "UTF-8\0AAAAAAAAAAAAAAAA";
foreach ([
    fn() => mb_convert_encoding('foo', $n, $n),
    fn() => mb_detect_encoding('foo', $n),
    fn() => mb_detect_order($n),
] as $f) {
    try {
        $f();
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}
var_dump(ini_set('mbstring.detect_order', $n));
var_dump(ini_set('mbstring.http_output', "binary\0AAAAAAAAAAAAAAAA"));
var_dump(ini_set('mbstring.http_output', 'SJIS'));
var_dump(ini_get('mbstring.http_output'));
var_dump(ini_set('mbstring.http_input', 'nope'));
var_dump(ini_set('mbstring.detect_order', 'SJIS,EUC-JP'));
var_dump(mb_detect_order());
var_dump(mb_http_input('L'));

// a surrogate from UCS-4 is not valid UTF-8; it becomes the substitute
// character, and the result is still flagged as valid UTF-8
$s = mb_convert_encoding("\x00\x00\xD8\x00", 'UTF-8', 'UCS-4BE');
var_dump(bin2hex($s), mb_check_encoding($s, 'UTF-8'));
var_dump(mb_check_encoding($s . "", 'UTF-8'));

// UCS-2 honours a leading byte order mark, and detection skips UTF-8's
var_dump(bin2hex(mb_convert_encoding("\xFF\xFE\x41\x00", 'UTF-8', 'UCS-2')));
var_dump(bin2hex(mb_convert_encoding("\xFE\xFF\x00\x41", 'UTF-8', 'UCS-2')));
var_dump(mb_detect_encoding("\xEF\xBB\xBFabc", ['UTF-8', 'SJIS']));

// uuencode opens its stream on the final (end) pass, even with no input
mb_internal_encoding('UUENCODE');
var_dump(bin2hex(mb_decode_mimeheader("")));
var_dump(bin2hex(mb_decode_mimeheader("6")));
