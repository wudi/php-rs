<?php
namespace NativeStrings;

class Rules {
    private const MAP = ["\0" => 'zero', "\xff" => '', '!' => "!\xff"];
    public static function translate($s) { return strtr($s, self::MAP); }
    public static function named($s) { return strtr(from: self::MAP, string: $s); }
}
class Derived extends Rules {}
class Text {
    public function __toString(): string { echo "convert\n"; return "a!\xff"; }
}

function edges($s, $n) {
    return [str_starts_with($s, $n), str_ends_with($s, $n)];
}
function words($s) {
    return [
        str_starts_with($s, "\xff"), str_starts_with($s, "\xff\0"),
        str_ends_with($s, "ab\0\xff"), str_ends_with($s, "1234ab\0\xff"),
    ];
}
function className($obj) { return get_class($obj); }
function nested($obj) { return str_ends_with(get_class($obj), '\\Derived'); }
function project($s) { return Rules::translate($s); }
function dynamicMap($s, $map) { return strtr($s, $map); }
function multiple($s) { return strtr($s, ['ab' => 'c', 'a' => 'x']); }

$obj = new Derived;
for ($i = 0; $i < 250; ++$i) {
    $v = words("\xff\0.1234ab\0\xff");
    $e = edges("a\0b", "b");
    $c = className($obj);
    $d = nested($obj);
    $m = project('unchanged');
    $r = dynamicMap('abc', ['a' => 'b', 'b' => 'c']);
    $w = multiple('abc');
}
var_dump($v, $e, $c, $d, $m, $r, $w);
foreach (['', "\xff", "\xff\0", "ab\0\xff", "1234ab\0\xff", "Z1234ab\0\xff", "1234ac\0\xff", "a!\xff\0!", 17, new Text] as $s) {
    var_dump(words($s), bin2hex(project($s)), bin2hex(Rules::named($s)));
}
foreach ([0, 1, 2, 3, 4, 7, 8, 9, 16, 31, 63, 64, 65, 128] as $len) {
    $n = substr(str_repeat("x\0\xff", 43), 0, $len);
    foreach ([$n, $n . 'a', 'b' . $n, substr($n, 1), ''] as $s) {
        echo implode('', array_map('intval', edges($s, $n))), ' ';
    }
    echo "\n";
}
var_dump(edges(12345, 45), edges(new Text, "\xff"), edges("a!\xff", new Text));
$input = str_repeat('x', 41);
$alias =& $input;
$copy = project($input);
$alias[0] = '!';
var_dump($copy[0], project($alias)[0], dynamicMap('ab', ['a' => '!', 'b' => '']));
class_alias(Derived::class, __NAMESPACE__ . '\\AliasName');
foreach ([new Rules, new AliasName, new \stdClass, new class extends Derived {}] as $o) {
    $name = className($o);
    $name[0] = 'X';
    var_dump(className($o) === $o::class, nested($o));
}
foreach ([fn() => className(null), fn() => edges([], ''), fn() => edges('', []), fn() => project([])] as $call) {
    try { $call(); } catch (\TypeError $e) { echo $e->getMessage(), "\n"; }
}

// Optional arguments and duplicate mask bytes exercise both span helpers.
function slices($s) {
    return [
        strcspn($s, "\0\xff\0"),
        strcspn($s, "a\0\xff", 1, -1),
        strcspn($s, "a\0\xffb", 1),
        strspn($s, "a\0\xffb"),
        substr_compare($s, 'AB', 0, 2, true),
        substr_compare($s, 'a', -1),
        strpos($s, 'b'),
        bin2hex(substr($s, -3)),
    ];
}
for ($i = 0; $i < 180; ++$i) {
    $result = slices("ab\xffb\0c");
}
var_dump($result, slices("a\0\xffb\0"), slices('xabc'));
