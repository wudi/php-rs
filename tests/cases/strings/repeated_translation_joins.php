<?php
declare(strict_types=1);

function translatePart(string $s, string $from, string $to): string {
    return strtr($s, $from, $to);
}
function joinParts(string $glue, array $parts): string {
    return implode($glue, $parts);
}

$from = "a\0b\xff" . str_repeat('x', 11) . 'a';
$to = "b\xffa\0" . str_repeat('!', 11) . 'c';
for ($i = 0; $i < 120; ++$i) {
    translatePart("a\0b\xff", $from, $to);
    joinParts("\0", ['ab', 'cd']);
}

// Alternate equal-length inputs and edit both alphabets in place.
foreach ([3, 4, 5, 7, 8, 9, 12, 15, 16, 17, 32, 64] as $n) {
    $plain = str_repeat('.', $n);
    $binary = substr(str_repeat("a\0b\xff", 16), 0, $n);
    $changed = $binary;
    $changed[intdiv($n, 2)] = 'x';
    foreach ([$binary, $binary, $changed, $plain, $plain, $binary] as $input) {
        $first = translatePart($input, $from, $to);
        $second = translatePart($input, $from, $to);
        $first[0] = '!';
        echo bin2hex(joinParts("\0", [$first, $second, $input])), "\n";
    }
    foreach (['b', "\0", "\xff", 'a'] as $last) {
        $from[15] = $last;
        $a = translatePart($binary, $from, $to . 'x');
        $to[15] = $last;
        $b = translatePart($binary, $from . 'x', $to);
        echo bin2hex(joinParts('', [$a, $b])), "\n";
    }
}

$ref = "x\0";
$sparse = [2 => 'first', 4 => 'remove', 'tail' => "\xff"];
unset($sparse[4]);
foreach (['', "\xff", "a\0", str_repeat('.', 65)] as $glue) {
    foreach ([[], [''], [&$ref], ['', ''], $sparse, [$ref, '', 'last'], [3, false, null, &$ref]] as $parts) {
        echo bin2hex(joinParts($glue, $parts)), "\n";
    }
}
