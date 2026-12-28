<?php
declare(strict_types=1);

function checkClass(string $pattern, string $subject): int|false {
    return preg_match($pattern, $subject);
}

$class = '~\A[a-c\x00\xff]+\z~';
var_dump(checkClass($class, ''), checkClass('~\A[a-c]*\z~', ''));
foreach ([...range(1, 17), 63, 64] as $length) {
    $s = substr(str_repeat("a\0bc\xff", 13), 0, $length);
    for ($i = 0; $i < 100; ++$i) {
        checkClass($class, $s);
    }
    foreach (range(0, $length - 1) as $at) {
        $bad = $s;
        $bad[$at] = '!';
        echo checkClass($class, $s), checkClass($class, $bad), checkClass($class, strrev($s));
    }
    echo "\n";
    var_dump(preg_match($class, $s, $m, PREG_OFFSET_CAPTURE), $m, preg_last_error());
}

// The same length can be accepted by several classes under different limits.
$old = ini_get('pcre.backtrack_limit');
foreach ([$old, '0', '1', $old] as $limit) {
    ini_set('pcre.backtrack_limit', $limit);
    foreach ([$class, '~^[a-b]+$~D', '~(*NO_JIT)^(a+)+$~'] as $pattern) {
        foreach (['aaaaaaaaaaa', 'aaaaaaaaaaa', 'aaaaaaaaaab', 'aaaaaaaaaa!'] as $s) {
            var_dump(checkClass($pattern, $s), preg_last_error());
        }
    }
}

// Same ends, middle word and length. Only the saved subject distinguishes
// the miss from a hit, an unmatched subgroup, and a different match offset.
$re = '~(?<key>X)(Y)?~';
$flags = PREG_OFFSET_CAPTURE | PREG_UNMATCHED_AS_NULL;
foreach ([32, 64, 127, 128, 129] as $length) {
    $base = str_repeat("\0", $length);
    $a = substr_replace($base, 'XY', 8, 2);
    $b = substr_replace($base, 'X', -9, 1);
    foreach ([$base, $a, $base, $b, $a, $b, $base] as $s) {
        var_dump(checkClass($re, $s));
        foreach ([0, 9] as $offset) {
            var_dump(preg_match($re, $s, $m, $flags, $offset), $m, preg_last_error());
        }
        echo bin2hex(preg_replace($re, '-', $s, -1, $count)), " $count\n";
    }
}
$valid = str_repeat('.', 10) . "é" . str_repeat('.', 36);
$invalid = substr_replace($valid, "\xff", 10, 1);
foreach ([$valid, $invalid, $valid] as $s) {
    var_dump(checkClass('~é~u', $s), preg_last_error());
    var_dump(preg_match('~é~u', $s, $m, $flags, 11), $m, preg_last_error());
}
var_dump(@preg_match('~[~', 'abc'), preg_last_error(), checkClass($class, 'abc'), preg_last_error());
