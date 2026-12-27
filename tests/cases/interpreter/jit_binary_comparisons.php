<?php
declare(strict_types=1);

function compareBytes($text, $part) {
    return (int) str_starts_with($text, $part)
        | ((int) ($text === $part) << 1)
        | ((int) ($text !== $part) << 2);
}
function literalBytes($text) {
    return match ($text) {
        "\0" => 1, "\xff" => 2, '0' => 3, '' => 4,
        "ab\0cd" => 5, "ab\0ce" => 6, '123456789' => 7, default => 8
    };
}
function prefixTemporary($s, $n) {
    return str_starts_with($s . "\0", substr($s, 0, $n));
}

$bytes = str_repeat("ab\0\xffCDxyz", 12);
$results = '';
for ($round = 0; $round < 3; ++$round) {
    for ($n = 0; $n <= 72; ++$n) {
        $s = substr($bytes, 0, $n);
        $copy = implode('', str_split($s));
        $results .= compareBytes($s, $copy);
        $results .= compareBytes($bytes, $copy);
        $results .= compareBytes($copy, $bytes);
        $results .= (int) prefixTemporary($s, $n);
        for ($j = 0; $j < $n; ++$j) {
            $other = $copy;
            $other[$j] = chr(ord($other[$j]) ^ 128);
            $results .= compareBytes($s, $other);
            $results .= compareBytes($bytes, $other);
        }
    }
    foreach (["\0", "\xff", '0', '', "ab\0cd", "ab\0ce", '123456789', '123456780', 'x'] as $s) {
        for ($i = 0; $i < 20; ++$i) $results .= literalBytes(substr('!' . $s, 1));
    }
}
echo strlen($results), ' ', crc32($results), "\n";
foreach ([[1, '1'], ['1', 1], [null, ''], ['', []]] as [$haystack, $needle]) {
    try { var_dump(compareBytes($haystack, $needle)); }
    catch (TypeError $e) { echo $e->getMessage(), "\n"; }
}
