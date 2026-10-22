<?php
// requires: mbstring
// 0xC0 and 0xC1 are not UTF-8 lead bytes (php-src 71a94c2225b); mblen_table_utf8
// says 1 for them, so they split as single bytes instead of starting a 2-byte
// sequence. The decoder still rejects the overlong pair.
foreach (["\xC0\x80A", "\xC0\xC1", "\xC0"] as $s) {
    echo bin2hex($s), "\n";
    var_dump(array_map('bin2hex', mb_str_split($s)));
    var_dump(mb_strlen($s, 'UTF-8'));
    var_dump(bin2hex(mb_substr($s, 1, null, 'UTF-8')));
    var_dump(bin2hex(mb_substr($s, 0, 2, 'UTF-8')));
    var_dump(bin2hex(mb_convert_encoding($s, 'UTF-8', 'UTF-8')));
    var_dump(mb_check_encoding($s, 'UTF-8'));
}
