<?php
function translated($value, $rules) {
    return strtr($value, $rules);
}

$rules = ["\xff" => 'X', 'z' => 'deleted', "\0" => '', 'a' => "\xff\0"];
unset($rules['z']);
for ($i = 0; $i < 150; ++$i) {
    $result = translated("xay", $rules);
}
echo bin2hex($result), "\n";
foreach (["\0", "a", "a1", "1a", "x\0y", "\xffz", "a\0\xffa", 'zzz'] as $text) {
    echo bin2hex(translated($text, $rules)), "\n";
}
$rules += ['b' => 'B', 'c' => 'C', 'd' => 'D', 'e' => 'E', 'f' => 'F'];
foreach (['xxxfx', 'fabcde', str_repeat('x', 512) . "a\0", str_repeat("a\xffb", 500)] as $text) {
    echo sha1(translated($text, $rules)), "\n";
}
$rules['a'] = str_repeat('b', 1024);
echo strlen(translated('xay', $rules)), "\n";
