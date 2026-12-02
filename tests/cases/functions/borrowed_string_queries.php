<?php
$text = "abc\0abc";
var_dump(
    strpos($text, 'abc'),
    strpos($text, 'abc', -3),
    strpos($text, '', strlen($text)),
    strpos($text, 'abc', 5),
    str_contains($text, "\0a"),
    str_starts_with($text, 'ab'),
    str_ends_with($text, "\0abc"),
    str_contains('', ''),
);

$name = 'strpos';
$callable = str_ends_with(...);
var_dump($name($text, "\0"), $callable($text, 'bc'));
var_dump(strpos(needle: '2', haystack: 123, offset: '1'));

foreach ([PHP_INT_MIN, PHP_INT_MAX] as $offset) {
    try {
        strpos($text, 'a', $offset);
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}

try {
    str_contains($text, []);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}

$bytes = "\xff\0aa!!";
$mask = "\xff\0a";
var_dump(
    strspn($bytes, $mask),
    strspn($bytes, $mask, 1, null),
    strspn($bytes, $mask, -5, -3),
    strcspn($bytes, '!', PHP_INT_MIN, PHP_INT_MAX),
    strcspn($bytes, '!', PHP_INT_MAX),
    strspn($bytes, $mask, 0, PHP_INT_MIN),
    strcspn($bytes, "\xff", 0, 1),
    strcspn($bytes, '', 1),
    strspn($bytes, '', 1),
    strspn($bytes, $mask, '1', '2'),
    strcspn(length: 3, characters: '!', string: $bytes),
);
