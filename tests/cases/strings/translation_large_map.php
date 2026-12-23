<?php
$map = [];
for ($i = 0; $i < 80; ++$i) $map["\xff$i"] = "v$i";
$map += ['a' => 'short', 'aa' => 'long', 'bbb' => '', "\0x" => 'nul', 'é' => 'e'];
foreach (["aaa", "abcbbb", "\0xé", "none", str_repeat('a', 64), str_repeat('a', 65)] as $s) {
    echo strtr($s, $map), "\n";
}
$map[12] = 'number';
echo strtr("a12", $map), "\n";
$map[''] = 'empty';
set_error_handler(function ($level, $message) { echo $message, "\n"; });
echo strtr("a12", $map), "\n";
restore_error_handler();
