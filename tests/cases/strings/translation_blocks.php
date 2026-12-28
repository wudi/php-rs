<?php
declare(strict_types=1);

function translateBlocks(string $s): string {
    return strtr($s, "A\0\xff\xa9A", "x!Z?B");
}

for ($i = 0; $i < 150; ++$i) {
    translateBlocks("....A\0é");
}
// Put the first change in each lane, across block boundaries and in a tail.
// A repeated source byte takes the last paired replacement.
foreach ([0, 1, 2, 3, 4, 5, 7, 8, 15, 16, 31, 64, 129] as $n) {
    $plain = str_repeat('.', $n);
    foreach ([$plain, $plain . 'A', $plain . "é\xff\0A.A", "A" . $plain . "\0"] as $s) {
        echo bin2hex(translateBlocks($s)), "\n";
        echo bin2hex(strtr($s, "A\xff", "\0")), "\n";
    }
}
$source = "a\0aé\xff";
foreach ([['a', 'a'], ['', 'a'], ["\0", "\xff"], ['é', 'xy'], ["a\0a", 'A!a']] as [$from, $to]) {
    $copy = strtr($source, $from, $to);
    echo bin2hex($copy), "\n";
    $copy[0] = 'X';
    echo bin2hex($source), "\n";
}
$rules = ["a" => 'z', "a\0" => 'a', "é" => "\0", "\xff" => 'é'];
echo bin2hex(strtr($source, $rules)), "\n";
unset($rules["a\0"], $rules["é"]);
echo bin2hex(strtr($source, $rules)), "\n";
