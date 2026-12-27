<?php
function shortCapture($re, $text, $flags = 0, $offset = 0) {
    $rc = preg_match($re, $text, $matches, $flags, $offset);
    return [$rc, $matches, preg_last_error()];
}

$re = '~(?<left>a)?(?<mid>.)(b)(c)?~s';
for ($i = 0; $i < 160; ++$i) {
    shortCapture($re, "a\0b");
}
foreach (["a\0b", "x\0b", "a\0x", str_repeat('z', 61)."a\0b", str_repeat('z', 62)."a\0b"] as $text) {
    var_dump(preg_match($re, $text));
    $first = shortCapture($re, $text);
    $first[1][0] = 'changed';
    foreach ([PREG_UNMATCHED_AS_NULL, PREG_OFFSET_CAPTURE, 0] as $flags) {
        var_dump(shortCapture($re, $text, $flags));
    }
}
foreach ([0, 0, 3, 0, 6] as $offset) {
    var_dump(shortCapture('~(?<name>.[0-9])~', 'a1 b2!', PREG_OFFSET_CAPTURE, $offset));
}
foreach (['~(a)(*MARK:hit)~', '~(a)(b)(c)(d)~', '~(a*)~', '~(?<x>a)?(b)~'] as $pat) {
    foreach (['abcd', 'b'] as $text) {
        shortCapture($pat, $text);
        var_dump(shortCapture($pat, $text, PREG_OFFSET_CAPTURE | PREG_UNMATCHED_AS_NULL));
    }
}
foreach (["é", "é", "\xff", "é"] as $text) {
    var_dump(shortCapture('~(.)~u', $text));
}
$old = ini_get('pcre.backtrack_limit');
foreach ([100000, 100000, 1, 100000] as $limit) {
    ini_set('pcre.backtrack_limit', $limit);
    var_dump(shortCapture('~(*NO_JIT)^(a+)+$~', 'aaaa'));
}
ini_set('pcre.backtrack_limit', $old);
