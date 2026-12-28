<?php
// requires: filter
$range = ['min_range' => 10, 'max_range' => 16, 'default' => 'outside'];
$options = ['flags' => FILTER_FLAG_ALLOW_HEX, 'options' => $range];
foreach (['9', 10, ' 0x10 ', '0x11', '010', false] as $n) {
    var_dump(filter_var($n, FILTER_VALIDATE_INT, $options));
}
var_dump($range, filter_var('12', FILTER_VALIDATE_INT, FILTER_FORCE_ARRAY));
foreach (['oN', 'NO', '', 'unknown'] as $s) {
    foreach ([0, FILTER_NULL_ON_FAILURE] as $flags) {
        var_dump(filter_var($s, FILTER_VALIDATE_BOOL, [
            'flags' => $flags, 'options' => ['default' => 'fallback'],
        ]));
    }
}
foreach (['127.0.0.1', '10.1.2.3', '1.2.3.04', '::1', '2001:db8::1', '::ffff:192.0.2.1', 'abc'] as $ip) {
    foreach ([0, FILTER_FLAG_IPV4, FILTER_FLAG_IPV6, FILTER_FLAG_NO_PRIV_RANGE, FILTER_FLAG_GLOBAL_RANGE] as $flags) {
        var_dump(filter_var($ip, FILTER_VALIDATE_IP, ['flags' => $flags]));
    }
}
foreach (['https://example.org', 'https://a.test/a?q', 'http://[::1]/', "https://a.test/\0", 'http://a b/'] as $url) {
    var_dump(filter_var($url, FILTER_VALIDATE_URL, [
        'flags' => FILTER_FLAG_PATH_REQUIRED, 'options' => ['uri_parser_class' => 'parse_url'],
    ]));
}
echo bin2hex(filter_var(implode('', array_map('chr', range(0, 255))), FILTER_SANITIZE_URL)), "\n";
var_dump(filter_var_array(['a' => '42', 'b' => '2,5', 'c' => 'abc'], [
    'a' => ['filter' => FILTER_VALIDATE_INT, 'options' => $range],
    'b' => ['filter' => FILTER_VALIDATE_FLOAT, 'options' => ['decimal' => ',', 'min_range' => 2]],
    'c' => ['filter' => FILTER_VALIDATE_REGEXP, 'options' => ['regexp' => '/^a/']],
]));

// Replacing the options array separates it. Replacing a referenced
// callable changes the next invocation, even during a recursive walk.
$values = ['one', ['two'], 'three'];
$alias =& $values;
$opts = ['options' => function ($v) use (&$alias, &$opts) {
    $alias[] = $v;
    $opts['options'] = 'strtoupper';
    return '[' . filter_var($v) . ']';
}];
var_dump(filter_var($values, FILTER_CALLBACK, $opts), $alias);
$fn = function ($v) use (&$fn) {
    $fn = 'strtoupper';
    return 'first';
};
var_dump(filter_var(['a', ['b'], 'c'], FILTER_CALLBACK, ['options' => &$fn]));
class AdjustRange {
    public function __toString(): string {
        global $range;
        $range['min_range'] = 14;
        return '12';
    }
}
var_dump(filter_var(new AdjustRange, FILTER_VALIDATE_INT, ['options' => &$range]));

class SwitchFilter {
    public function first($s) {
        global $callable;
        $callable[1] = 'later';
        return "first $s";
    }
    public function later($s) {
        return "later $s";
    }
}
$callable = [new SwitchFilter, 'first'];
var_dump(filter_var(['x', 'y'], FILTER_CALLBACK, ['options' => $callable]));
$callable[1] = 'first';
var_dump(filter_var(['x', 'y'], FILTER_CALLBACK, ['options' => &$callable]));
