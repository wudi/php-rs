<?php
declare(strict_types=1);

function testBytes(string $pattern, string $subject): int|false {
    return preg_match($pattern, $subject);
}

// Bit 29 of the first word cancels bit 0 of the rotated second word.
// Both keys fold to zero, so a hit must still verify the exact bytes.
$zero = str_repeat("\0", 16);
$pair = $zero;
$pair[3] = " ";
$pair[8] = "\x01";
$re = '~(?<byte>[ \x01])~';
for ($i = 0; $i < 120; ++$i) {
    testBytes($re, $zero);
}
foreach ([$pair, $zero, $pair, $pair, $zero] as $s) {
    var_dump(testBytes($re, $s));
    var_dump(preg_match($re, $s, $m, PREG_OFFSET_CAPTURE), $m);
    $out = preg_replace_callback($re, static function ($m) use ($re, $zero) {
        var_dump(testBytes($re, $zero));
        return (string) $m['byte'][1];
    }, $s, -1, $count, PREG_OFFSET_CAPTURE);
    var_dump(bin2hex($out), $count, preg_last_error());
}

// Equal-length binary patterns share a middle byte. Alternate the first
// literal and the final modifier on either side of the comparison cutoffs.
foreach ([8, 9, 16, 17, 31, 32, 33, 63, 64, 65] as $length) {
    $padding = str_repeat('.', $length - 6);
    $s = 'A' . $padding . "\0b";
    foreach (['a', 'A', 'x', 'a'] as $first) {
        foreach (['i', 'D', 'i'] as $mode) {
            $pattern = "~$first$padding\0b~$mode";
            echo testBytes($pattern, $s), testBytes($pattern, $s), ' ';
        }
    }
    echo "\n";
}

// Eviction inside a callback must preserve the outer matcher and invalidate
// old candidates. Reuse the same subject with pattern order and UTF checks.
$utf = '~(?<ch>é|β)(!)?~u';
$text = str_repeat('.', 14) . "é!\0β";
$flags = PREG_OFFSET_CAPTURE | PREG_UNMATCHED_AS_NULL;
foreach ([$text, $text . "\xff", $text] as $s) {
    var_dump(testBytes($utf, $s), preg_last_error());
}
$out = preg_replace_callback($utf, static function ($m) use ($re, $pair) {
    static $first = true;
    if ($first) {
        $first = false;
        for ($i = 0; $i < 4100; ++$i) {
            testBytes("~(?#$i).~", 'x');
        }
    }
    var_dump(testBytes($re, $pair), $m['ch'], $m[2]);
    return (string) $m['ch'][1];
}, $text, -1, $count, $flags);
var_dump(bin2hex($out), $count, preg_last_error());
var_dump(preg_match_all($utf, $text, $all, PREG_PATTERN_ORDER | $flags), $all);

$old = ini_get('pcre.backtrack_limit');
foreach ([$old, '1', $old] as $limit) {
    ini_set('pcre.backtrack_limit', $limit);
    foreach (['~(*NO_JIT)^(a+)+$~', '~^[a-z\x00-\x1f]+$~D'] as $pattern) {
        foreach (['aaaaaaaa!', 'aaaaaaaaa', 'aaaaaaaaa'] as $s) {
            var_dump(testBytes($pattern, $s), preg_last_error());
        }
    }
}
