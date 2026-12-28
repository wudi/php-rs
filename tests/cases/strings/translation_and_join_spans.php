<?php
declare(strict_types=1);

function mappedBytes(string $s, string $from, string $to): string {
    return strtr($s, $from, $to);
}

function joinedSpans(string $glue, array $pieces): string {
    return implode($glue, $pieces);
}

$from = "\0\xffab" . str_repeat('x', 21) . 'a';
$to = "\xff\0ba" . str_repeat('z', 21) . 'c';
for ($i = 0; $i < 120; ++$i) {
    mappedBytes("a\0b.\xff", $from, $to);
    joinedSpans("\0", ['left', 'middle', 'right']);
}
foreach ([['', 'x'], ["\0", "\xff"], ['ab', 'ba'], ["é", "XY"], [$from, $to], [$from, $to . 'z']] as [$src, $dst]) {
    foreach ([...range(0, 18), 31, 32, 33, 257] as $n) {
        $unchanged = str_repeat('.', $n);
        $binary = substr(str_repeat("a\0b\xfféx", 40), 0, $n);
        $result = mappedBytes($unchanged, $src, $dst) . mappedBytes($binary, $src, $dst);
        foreach ([0, intdiv($n, 2), $n - 1] as $at) {
            $result .= mappedBytes(substr_replace($unchanged, $src[0] ?? '.', $at, 1), $src, $dst);
        }
        echo strlen($result), ' ', crc32($result), "\n";
    }
}
var_dump(strtr("a\0ababa", ['ab' => '!', "a\0" => 'ab', 'a' => '']));

foreach (['', "\0", "\xff:", 'abc', "ab\0cd", str_repeat('!', 65)] as $glue) {
    foreach ([...range(0, 18), 62, 63, 64, 65, 126, 127, 128, 129, 1024] as $n) {
        $part = substr(str_repeat("012\0\xff6789", 114), 0, $n);
        $sparse = [2 => $part, 4 => 'discard', 5 => '', 8 => $part];
        unset($sparse[4]);
        foreach ([[], [$part], [$part, $part], [$part, '', "z\0"], $sparse,
                  ['first' => '', 9 => $part, 'last' => "\xff", 3 => 'tail']] as $parts) {
            $out = joinedSpans($glue, $parts);
            echo strlen($out), ' ', crc32($out), "\n";
        }
    }
}
$value = 'before';
$parts = ['x', &$value, 7, false, null, new class {
    public function __toString(): string { echo "convert\n"; return 'object'; }
}];
var_dump(joinedSpans('|', $parts));
$value = 'after';
var_dump(joinedSpans('', $parts), joinedSpans("\0", ['', '', '']));
