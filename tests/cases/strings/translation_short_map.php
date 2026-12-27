<?php
function translate_short($s, $map) {
    return strtr($s, $map);
}
$escape = ['<' => '&lt;', '>' => '&gt;', '&' => '&amp;', '"' => '&quot;', "'" => '&apos;'];
for ($i = 0; $i < 300; $i++) {
    $s = str_repeat('plain', 3);
    $result = translate_short($s, $escape);
}
debug_zval_dump($s, $result);
foreach (['', 'a&b', '<x>', '"quoted"', "x\x00'y", str_repeat('a', 64), str_repeat('a', 65)] as $text) {
    var_dump(translate_short($text, $escape));
}
$map = ['x' => 'short', 'xx' => 'long', "\0" => 'nul', "\xff" => 'byte'];
var_dump(translate_short("xxx\0\xff", $map), translate_short('safe', $map));
unset($map['x']);
var_dump(translate_short('x', $map), translate_short('xx', $map));
$map[12] = 'number';
var_dump(translate_short('12', $map));
set_error_handler(function ($severity, $message) { echo $message, "\n"; });
var_dump(translate_short('safe', ['x' => 's', '' => 'warning']));
restore_error_handler();
class Replacement {
    public function __toString() {
        echo "converted\n";
        return 'matched';
    }
}
$rules = ['a' => new Replacement, 'b' => 'other'];
var_dump(translate_short('none', $rules), translate_short('aa', $rules));
foreach ([["\0" => 'zero', '&' => 'and'], ["\0" => '&', '&' => 'and', "\xff" => 'high']] as $rules) {
    foreach (["plain", "\xff&\0", str_repeat('p', 64) . "&\0\xff"] as $text) {
        echo bin2hex(translate_short($text, $rules)), "\n";
    }
}
