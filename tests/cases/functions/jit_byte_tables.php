<?php
namespace FastByteTables;

class Fields {
    protected const FROM = "_ABC\0\xffA";
    protected const TO = "-abc!#z";
    public const DELIMITERS = "/\0\xff";

    public static function normalized($value) {
        return strtr($value, self::FROM, self::TO);
    }

    public static function suffix($value) {
        return strpbrk($value, self::DELIMITERS);
    }

    public static function late($value) {
        return strpbrk($value, static::DELIMITERS);
    }
}

class ChildFields extends Fields {
    public const DELIMITERS = '_';
}

function literals($s) {
    return [strtr($s, "ABCD", 'bc'), strpbrk($s, "A\0"), strtr($s, '', 'abc')];
}

function dynamic_mask($s, $mask) {
    return strpbrk($s, $mask);
}

for ($i = 0; $i < 300; ++$i) {
    Fields::normalized('ABC');
    Fields::suffix('abc');
    Fields::late('abc');
    literals('abc');
    dynamic_mask('abc', 'b');
}

foreach (['', 'ABC_D', "a\0B", "\xffA/BB", 'plain', 'A_A', 42] as $s) {
    var_dump(Fields::normalized($s), Fields::suffix($s), ChildFields::late($s), literals($s));
}
foreach (['', 'x', '0', 'ba'] as $mask) {
    try {
        var_dump(dynamic_mask('abc', $mask));
    } catch (\ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}

class StringInput {
    public function __toString(): string { echo "convert\n"; return "A_B/"; }
}
var_dump(Fields::normalized(new StringInput()), Fields::suffix(new StringInput()));
try {
    Fields::suffix([]);
} catch (\TypeError $e) {
    echo $e->getMessage(), "\n";
}

function identical_pair($s) { return strtr($s, 'a', 'a'); }
function unchanged($s) { return strtr($s, 'xy', 'yz'); }
function named($s) { return strtr(to: 'YZ', string: $s, from: 'AB'); }
function unpacked($s) { return strpbrk(...[$s, 'A/']); }
for ($i = 0; $i < 300; ++$i) {
    identical_pair('abc');
    unchanged('abc');
    named('abc');
    unpacked('abc');
}
var_dump(named('AB'), unpacked('x/A'));
$source = str_repeat('a', 9);
$copy = identical_pair($source);
debug_zval_dump($source);
$shared = unchanged($source);
debug_zval_dump($source);

class Replacements {
    private const TERMS = ['', 'ab', 'b', "\0", "\xff"];
    public static function normalize($s) {
        return str_replace(self::TERMS, '.', $s);
    }
}
function substitute($s) {
    return str_replace(['a', 'b', 'cd'], ['b', 'xy'], $s);
}
function counted($s) {
    $count = -1;
    $result = str_replace(['a', 'b'], '!', $s, $count);
    return [$result, $count];
}
for ($i = 0; $i < 300; ++$i) {
    Replacements::normalize('xyz');
    substitute('xyz');
    counted('xyz');
}
foreach (['', 'xyz', 'a', 'abcd', "\0\xff", 123, ['xyz', 'abc'], new StringInput()] as $s) {
    var_dump(Replacements::normalize($s), substitute($s), counted($s));
}
$source = str_repeat('z', 12);
$copy = substitute($source);
debug_zval_dump($source);
