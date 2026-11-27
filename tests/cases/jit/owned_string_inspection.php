<?php
// Native string inspection receives copied metadata, including unsigned bytes.
function owned_string_byte(string $s): int {
    return ord($s) + strlen($s);
}
function owned_string_length(string $s): int {
    return strlen($s);
}
$sum = 0;
for ($i = 0; $i < 256; $i++) {
    $sum += owned_string_byte(chr($i));
    $sum += owned_string_length(chr($i));
}
var_dump($sum);
foreach (["", "a\0", "\x80", "\xff", str_repeat("\xff\0", 8193)] as $s) {
    var_dump(owned_string_length($s));
}
// Exercise OSR with immutable bytes whose first byte has the high bit set.
$s = str_repeat("\xff\0", 4096);
$total = 0;
for ($i = 0; $i < 256; $i++) {
    $total += strlen($s);
}
var_dump($total);
// Keep the original value and compiled call usable after caller-side COW.
$copy = $s;
$copy[0] = "x";
var_dump(owned_string_length($s), owned_string_length($copy));
var_dump(owned_string_byte("\xff"), owned_string_byte("\0"));
// The native guard must replay the call for PHP 8.5's exact deprecation.
var_dump(owned_string_byte(""), owned_string_byte("\xff\0"));
