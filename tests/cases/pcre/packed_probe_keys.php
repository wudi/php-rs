<?php
declare(strict_types=1);

function matchesBytes(string $pattern, string $s): int|false {
    return preg_match($pattern, $s);
}

// Exercise both ends of every block and the overlap at the beginning.
// A failed edit must not validate the next subject's unchanged bytes.
$class = '~\A[a-c\x00\xff]+\z~';
foreach ([2, 7, 8, 9, 15, 16, 17, 31, 32, 33, 47, 48, 49, 63, 64] as $len) {
    $s = str_repeat('a', $len);
    foreach (['a', 'b', 'c', "\0", "\xff"] as $byte) {
        matchesBytes($class, str_repeat($byte, $len));
    }
    for ($i = 0; $i < $len; ++$i) {
        $s[$i] = '!';
        echo matchesBytes($class, $s), matchesBytes($class, $s);
        $s[$i] = $i % 2 ? "\0" : 'b';
        echo matchesBytes($class, $s), matchesBytes($class, $s);
    }
    echo "\n";
}

// Different subjects share all sampled words. Cycle past the number of
// ways, then revisit them in reverse order with different search offsets.
$re = '~[A-D]~';
$lower = static fn($m) => strtolower($m[0]);
foreach ([64, 128, 129] as $len) {
    $s = str_repeat('.', $len);
    foreach (str_split('ABCDEDCBAA') as $byte) {
        $s[18] = $byte;
        var_dump(matchesBytes($re, $s));
        foreach ([0, 19, 0] as $offset) {
            var_dump(preg_match($re, $s, $m, PREG_OFFSET_CAPTURE, $offset), $m);
        }
        $out = preg_replace_callback($re, $lower, $s, -1, $count);
        var_dump($out[18], $count, preg_match_all($re, $s, $sets, PREG_SET_ORDER), $sets);
    }
}

// Inline keys include the length, start offset and live limit epoch.
foreach (['', "\0", "a\0", "\0a", "aaaaaaa\0", "\0aaaaaaa", 'aaaaaaaa'] as $s) {
    foreach ([0, strlen($s), 0] as $start) {
        var_dump(preg_match('~a+~', $s, $m, PREG_OFFSET_CAPTURE, $start), $m);
    }
}
foreach ([1000000, 0, 1000000] as $limit) {
    ini_set('pcre.backtrack_limit', $limit);
    foreach (['aaaaaaaa', 'aaaaaaa!', 'aaaaaaaa'] as $s) {
        var_dump(matchesBytes('~(*NO_JIT)^(a+)$~', $s), preg_last_error());
    }
}
ini_restore('pcre.backtrack_limit');

// Alternate inputs of equal length, then change the final mapping of
// a repeated source byte. The unpaired suffix must have no effect.
$from = "ABCDEFGHIJKLMNOP\0A";
foreach (range(3, 17) as $len) {
    $a = str_repeat('.', $len);
    $b = $a;
    $b[intdiv($len, 2)] = 'A';
    $c = $b;
    $c[$len - 1] = "\0";
    foreach (["abcdefghijklmnop!?", "abcdefghijklmnop!#", "abcdefghijklmnop!?x"] as $to) {
        foreach ([$a, $b, $a, $b, $c, $b, $c] as $s) {
            echo bin2hex(strtr($s, $from, $to)), ' ';
        }
        echo "\n";
    }
}
