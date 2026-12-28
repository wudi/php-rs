<?php
declare(strict_types=1);

function mapBytes(string $s, string $from, string $to): string {
    return strtr($s, $from, $to);
}

// Exercise both entries of each width, including keys made of all zeroes.
// A changed result must be independent of the input and every later hit.
$from = "\0\xff" . implode('', range('A', 'Z'));
$to = strrev($from);
for ($length = 3; $length <= 17; ++$length) {
    $a = str_repeat("\0", $length);
    $b = $a;
    $b[intdiv($length, 2)] = "\xff";
    $c = $a;
    $c[$length - 1] = 'A';
    foreach ([$a, $b, $a, $b, $c, $b, $a, str_repeat('.', $length)] as $s) {
        $copy = mapBytes($s, $from, $to);
        $copy[0] = '!';
        echo bin2hex(mapBytes($s, $from, $to)), ':', bin2hex($copy), "\n";
    }
}

// Change every position on each side, including the overlap of the saved
// end blocks. Switch alphabets while the same two input widths stay hot.
foreach ([16, 17, 24, 31, 32, 33, 48, 49, 63, 64, 65] as $n) {
    $left = implode('', array_map('chr', range(0, $n - 1)));
    $right = str_repeat('!', $n);
    $out = '';
    for ($i = 0; $i < $n; ++$i) {
        $a = $left;
        $b = $right;
        $a[$i] = "\xff";
        $b[$i] = "\x80";
        foreach ([$left, $a, $left] as $src) {
            foreach ([$right, $b, $right] as $dst) {
                foreach ([4, 8, 9, 16] as $width) {
                    $text = str_repeat(chr($i), $width - 1) . "\xff";
                    $out .= mapBytes($text, $src . "\xff", $dst);
                    $out .= mapBytes($text, $src, $dst . "\0");
                }
            }
        }
    }
    echo $n, ' ', sha1($out), "\n";
}
