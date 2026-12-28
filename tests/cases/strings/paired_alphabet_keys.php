<?php
declare(strict_types=1);

function translateAlphabet(string $s, string $from, string $to): string {
    return strtr($s, $from, $to);
}

// Exercise both ends of the paired prefix and every interior position.
// The trailing unpaired byte must never affect the cached translation.
foreach ([15, 16, 17, 24, 31, 32, 33, 48, 63, 64, 65] as $n) {
    $from = substr(implode('', array_map('chr', range(0, 64))), 0, $n);
    $to = strrev($from);
    $s = $from . "\xff\0";
    $output = '';
    for ($i = 0; $i < $n; ++$i) {
        $src = $from;
        $dst = $to;
        $src[$i] = "\xff";
        $dst[$i] = "\x80";
        $output .= translateAlphabet($s, $from, $to);
        $output .= translateAlphabet($s, $src, $to . '!');
        $output .= translateAlphabet($s, $src . '!', $dst);
        $output .= translateAlphabet($s, $src, $dst);
    }
    echo $n, ' ', crc32($output), "\n";
}
