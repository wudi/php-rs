<?php
declare(strict_types=1);

function prefixTranslation(string $text, array $map): string {
    return strtr($text, $map);
}

$map = ['ab' => 'abc', 'aba' => '!', 'abab' => '', "ab\0" => "\xff"];
$gap = str_repeat('.', 513);
for ($i = 0; $i < 100; ++$i) {
    prefixTranslation($gap . 'ababa', $map);
}
foreach (["", 'a', 'aa', 'ababa', 'abaab', "ab\0ab", $gap, $gap . 'ax', "aba{$gap}ab"] as $s) {
    $out = prefixTranslation($s, $map);
    echo strlen($out), ' ', bin2hex(substr($out, -8)), "\n";
}
$before = $map;
unset($map['aba']);
$map['ab'] = 'new';
$map["\0"] = 'ab';
$map["\0x"] = 'nul';
$map["\xffa"] = 'high';
$s = "aba\0x\xffaab\0";
foreach ([$map, $before, $map] as $rules) {
    echo bin2hex(prefixTranslation($s, $rules)), "\n";
}
$map['bc'] = 'fourth';
var_dump(prefixTranslation($gap, $map) === $gap, prefixTranslation('abcabcbc', $map));
$map[12] = 'n';
$map[-1] = 'minus';
$map['012'] = 'leading';
var_dump(prefixTranslation('12012-1ab', $map));
set_error_handler(function ($severity, $message) { echo $message, "\n"; });
var_dump(prefixTranslation('abc', ['' => 'ignored', 'ab' => 'X', 'abc' => 'Y']));
var_dump(prefixTranslation('', ['' => 'ignored', 'a' => 'b']));
restore_error_handler();

$rules = [];
for ($i = 1; $i <= 31; $i++) {
    $rules[str_repeat('a', $i)] = "[$i]";
}
var_dump(prefixTranslation(str_repeat('a', 65), $rules));
foreach ([16, 17, 24, 31, 32, 33, 64] as $n) {
    $from = substr(str_repeat("01234567\0ABC\xffxyz", 4), 0, $n);
    $to = strrev($from);
    $text = "A0z\0\xffA0z";
    foreach ([0, intdiv($n, 2), $n - 1] as $i) {
        $from[$i] = 'A';
        echo bin2hex(strtr($text, $from, $to)), "\n";
        $to[$i] = '!';
        echo bin2hex(strtr($text, $from, $to . 'tail')), "\n";
    }
}
foreach (["a", "a\0a", "\0\0", $gap . "\0"] as $text) {
    echo bin2hex(substr(strtr($text, "\0", "xy"), -4)), "\n";
}
