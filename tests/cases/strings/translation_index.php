<?php
function translateBytes($text, $rules) {
    return strtr($text, $rules);
}

$rules = ["\0" => 'A', '!' => 'deleted', "\xff" => '', 'A' => "B\xff"];
unset($rules['!']);
foreach ([3, 4, 8, 9, 30, 31, 32] as $size) {
    while (count($rules) < $size) {
        $rules[chr(0x80 + count($rules))] = str_repeat('A', count($rules));
    }
    $last = array_key_last($rules);
    foreach (["", "unchanged", "ab\0", "A\xff", "A\0A\xff", "é$last$last", str_repeat($last, 300)] as $s) {
        $out = translateBytes($s, $rules);
        echo strlen($out), ' ', bin2hex(substr($out, 0, 12)), ' ', crc32($out), "\n";
    }
}
var_dump(translateBytes("ababa", ['a' => '', 'b' => '']));
foreach (range(0, 11) as $i) {
    $s = str_repeat('x', $i) . "\0\xffA";
    echo bin2hex(strtr($s, "\0A\xffA", "AX\0Y")), "\n";
}
$replacement = 7;
$map = ['x' => &$replacement, 'y' => 'x'];
var_dump(translateBytes('yxx', $map), $replacement);
$replacement = 'b';
var_dump(translateBytes('yxx', $map));
set_error_handler(function ($level, $message) { echo $message, "\n"; });
var_dump(translateBytes('aaaa', ['a' => 'A', '' => 'warn', 'aa' => 'long']));
var_dump(translateBytes(1203, ['1' => 'one', '0' => 'zero']));
restore_error_handler();
