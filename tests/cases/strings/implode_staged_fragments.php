<?php
declare(strict_types=1);

function joinedBytes(string $separator, array $parts): string {
    return bin2hex(implode($separator, $parts));
}

for ($i = 0; $i < 100; ++$i) {
    joinedBytes("\0", ['a', 'b', 'c']);
}
foreach (['', "\0", "\xff:", "a\0b", str_repeat('β', 33)] as $glue) {
    foreach ([0, 1, 2, 3, 4, 7, 8, 9, 15, 16, 17, 63, 64, 65] as $length) {
        $a = str_repeat("\xff", $length);
        $b = str_repeat("\0", 65 - $length);
        $sparse = ['a' => $a, 7 => 'skip', 10 => '', 'b' => $b];
        unset($sparse[7]);
        foreach ([[], [$a], [$a, $b], [$b, $a], [$a, $b, ''], $sparse] as $parts) {
            $hex = joinedBytes($glue, $parts);
            echo strlen($hex), ' ', crc32($hex), "\n";
        }
    }
}

// Stage exactly up to each scratch boundary, then exceed it by one.
foreach ([-1, 0, 1] as $delta) {
    $part = str_repeat('x', 61 + $delta);
    $long = str_repeat('y', 100);
    var_dump(joinedBytes("a\0b", [$part, $long]), joinedBytes("a\0b", [$long, $part]));
    var_dump(joinedBytes("a\0b", [$part, str_repeat('z', 61), 'more', '', $long]));
}

$part = 'a';
$pieces = [&$part, new class {
    public function __toString(): string {
        echo "converted\n";
        return "b\0c";
    }
}, &$part];
foreach (['', false, 42, "\0\xff"] as $part) {
    var_dump(joinedBytes('|', $pieces));
}
