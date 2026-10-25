<?php
// requires: zlib
// zlib.c php_zlib_encode / php_zlib_decode: every encoding and level, the
// zero-terminated input, the ANY-encoding raw retry.
$data = str_repeat("The quick brown fox jumps over the lazy dog. 0123456789\n", 20);
foreach ([ZLIB_ENCODING_RAW, ZLIB_ENCODING_GZIP, ZLIB_ENCODING_DEFLATE] as $enc) {
    foreach ([0, 1, 6, 9, -1] as $level) {
        $c = gzdeflate($data, $level, $enc);
        var_dump(strlen($c) > 0, gzinflate($c, 0, $enc) === $data);
    }
}
var_dump(gzcompress($data) === gzdeflate($data, -1, ZLIB_ENCODING_DEFLATE));
var_dump(gzuncompress(gzcompress($data)) === $data);
var_dump(gzencode($data) === gzdeflate($data, -1, ZLIB_ENCODING_GZIP));
var_dump(gzdecode(gzencode($data)) === $data);
var_dump(bin2hex(gzencode("abc", 9)));
var_dump(bin2hex(gzdeflate("abc", 9)));
var_dump(bin2hex(gzcompress("abc", 9)));
var_dump(strlen(gzencode("", 6)), strlen(gzdeflate("", 6)));
// bad data: the warning text and the raw retry of the ANY encoding
var_dump(gzinflate("not compressed"));
var_dump(gzuncompress("not compressed"));
var_dump(gzdecode("not compressed"));
var_dump(gzuncompress(gzdeflate($data)));
var_dump(gzinflate(gzcompress($data)));
// max_length cuts the output short
var_dump(strlen(gzinflate(gzdeflate($data), 10)));
var_dump(gzinflate(gzdeflate($data), 10, ZLIB_ENCODING_RAW));
