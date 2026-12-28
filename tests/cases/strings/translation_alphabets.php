<?php
declare(strict_types=1);

function translateBytes(string $input, string $from, string $to): string {
    return strtr($input, $from, $to);
}

// Change each side in place, including duplicate keys and unpaired tails.
foreach ([15, 16, 17, 32, 63, 64, 65] as $length) {
    $from = substr(str_repeat("a\0é?b+%\xff", 9), 0, $length);
    $to = substr(str_repeat("b+\xff\0%a?_", 9), 0, $length);
    $text = "a\0é?b+%\xff/unchanged";
    for ($i = 0; $i < 100; ++$i) {
        translateBytes($text, $from, $to);
    }
    foreach (["\0", "\xff", 'a', '?'] as $byte) {
        $from[$length - 1] = $byte;
        echo bin2hex(translateBytes($text, $from, $to)), "\n";
        $to[$length - 1] = $byte;
        echo bin2hex(translateBytes($text, $from, $to)), "\n";
        echo bin2hex(translateBytes($text, $from . 'a', $to)), "\n";
        echo bin2hex(translateBytes($text, $from, $to . 'a')), "\n";
    }
}
