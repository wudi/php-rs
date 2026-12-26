<?php
namespace Counts;

function countRange($bytes, $needle, $offset, $length) {
    return substr_count($bytes, $needle, $offset, $length);
}

function countPair($bytes, $needle) {
    return substr_count($bytes, $needle) + \substr_count($bytes, $needle, -3);
}

for ($i = 0; $i < 200; ++$i) {
    countRange('aaaaa', 'aa', 0, 5);
    countPair('aaaaa', 'aa');
}
var_dump(countPair('aaaaa', 'aa'), countPair("\0\0a\0\0a\0", "\0a"));
foreach ([
    ['aaaaaa', 'aa', 1, null],
    ['aaaaaa', 'aa', -5, -1],
    ['abc', 'abc', -3, 3],
    ['abc', 'abc', 3, 0],
    [str_repeat('abc', 257) . 'ab' . str_repeat('abc', 31), 'abc', 0, null],
    [str_repeat('abc,', 127) . 'a', 'abc', 1, -1],
    [str_repeat('a', 4096) . 'b', str_repeat('a', 128) . 'b', 0, null],
    [str_repeat("a\0", 33) . 'a', "a\0a", 0, null],
    ["\0a\0a", "\0", -4, -1],
    ['abc', '', 4, 8],
    ['abc', 'c', -4, null],
    ['abc', 'c', PHP_INT_MIN, 1],
    ['abc', 'c', PHP_INT_MAX, 0],
    ['abc', 'c', 1, PHP_INT_MAX],
    ['abc', 'c', 2, -2],
    ['abc', 'c', 2, PHP_INT_MIN],
    ['abc', 'c', 0, '3'],
] as $args) {
    try {
        var_dump(countRange(...$args));
    } catch (\ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}

namespace Shadow;
function substr_count($text, $needle) { return "local $needle"; }
function localCount($text) {
    return [substr_count($text, 'aa'), \substr_count($text, 'aa')];
}
for ($i = 0; $i < 200; ++$i) $result = localCount('aaaaa');
var_dump($result);
