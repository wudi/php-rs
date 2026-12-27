<?php
namespace PreparedCalls;

function text($value) { return $value; }

$replace = 'substr_replace';
foreach ([-PHP_INT_MAX, -2, 0, 4, PHP_INT_MAX] as $offset) {
    foreach ([null, -3, 0, 1, PHP_INT_MAX] as $length) {
        echo bin2hex($replace(text("a\0bc"), "x\0", $offset, $length)), "\n";
    }
}
var_dump(substr_replace('abcd', 'e', 2), substr_replace(...['abc', '', 0, 3]));
var_dump(substr_replace(['k' => 'abc', 7 => 'def'], ['!', '?'], [1, -1], [1, 0]));
foreach (['/a?b=c#', "https://u:p@host:81/a\tb?x=\0#q", 'http://'] as $url) {
    var_dump(parse_url(text($url)));
    foreach ([PHP_URL_PORT, PHP_URL_PATH, PHP_URL_QUERY, PHP_URL_FRAGMENT] as $key) {
        var_dump(parse_url($url, $key));
    }
}
var_dump(str_repeat(text('xy'), 3), str_repeat('', 42), str_repeat('abc', 0));
foreach ([
    fn() => parse_url('/path', 99),
    fn() => str_repeat('x', -1),
    fn() => substr_replace('a', 'z', []),
    fn() => array_replace([1], 3),
] as $fail) {
    try { $fail(); } catch (\Throwable $e) {
        echo get_class($e), ' ', $e->getMessage(), "\n";
    }
}

$value = 4;
$first = [6 => 'original', 'item' => 'old', 'ref' => &$value];
$second = ['item' => 'new', 1 => 'inserted', 'alias' => &$value];
$out = array_replace($first, $second);
$out['ref']++;
$out['item'] = 'changed';
var_dump($out, $first, $second, array_replace($out, []));
$filtered = array_filter($out, function ($v) use (&$value) {
    if ($v === 'original') $value = 9;
    return $v !== 'changed';
});
$value++;
var_dump($filtered, array_map(static fn($v) => $v, $filtered));
var_dump(json_encode([PHP_INT_MIN => PHP_INT_MAX, 'n' => '-15'], JSON_NUMERIC_CHECK));
