<?php
declare(strict_types=1);

function decoded(string $s): string {
    return bin2hex(rawurldecode($s)) . '/' . bin2hex(urldecode($s));
}

function translated(string $s, string $from, string $to): string {
    return strtr($s, $from, $to);
}

$from = "A\0B\xff" . str_repeat('x', 12) . 'A';
$to = "a\xffb\0" . str_repeat('-', 12) . '!';
for ($i = 0; $i < 120; ++$i) {
    decoded('plain');
    translated($i % 2 ? "AB\0x" : '....', $from, $to);
}

// Include escapes across the overlapping words, partial escapes, plus
// signs, and bytes with their high bit set next to either marker.
foreach (range(3, 9) as $n) {
    $base = substr("\0\xff\xa5\xab\x80\x01\x26\x2c\x00", 0, $n);
    echo decoded($base), "\n";
    for ($at = 0; $at < $n; ++$at) {
        foreach (['+', '%', '%2B', '%00', '%ff', '%G0', '%%41', '+%2b'] as $escape) {
            $length = min(strlen($escape), $n - $at);
            echo decoded(substr_replace($base, substr($escape, 0, $length), $at, $length)), "\n";
        }
    }
}

// Alternate two keys, evict one, then change the paired alphabet in place.
foreach ([3, 4, 7, 8, 9, 15, 16, 17] as $n) {
    $a = str_repeat('.', $n);
    $b = $c = $a;
    $b[intdiv($n, 2)] = 'A';
    $c[intdiv($n, 2)] = "\0";
    foreach (['!', "\0", 'B'] as $last) {
        $to[16] = $last;
        foreach ([$a, $b, $a, $b, $c, $b, $c, $a] as $input) {
            $out = translated($input, $from, $to);
            $out[0] = 'z';
            echo bin2hex(translated($input, $from, $to)), ' ', bin2hex($input), "\n";
        }
    }
}
