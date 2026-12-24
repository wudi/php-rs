<?php
function literal_branches($s) {
    if ($s === 'alpha') return 'a';
    if ('beta' === $s) return 'b';
    if ('' === $s) return 'empty';
    if ($s === false) return 'false';
    if (true === $s) return 'true';
    if ($s === null) return 'null';
    if (-17 === $s) return 'negative';
    if ($s !== 0) return 'other';
    return 'zero';
}

function literal_results($s) {
    return [$s === 'alpha', "b\0a" !== $s, false === $s, $s !== true,
        null !== $s, $s === -17, $s === 0, '' !== $s, $s === 1.0];
}

function string_cases($segment) {
    return match ($segment) {
        'alpha' => 1,
        "a\0b", 'beta' => 2,
        'delta' => 3,
        'gamma' => 4,
        'alpha' => 5,
        '0' => 6,
        '' => 7,
        '00' => 8,
        "\xff" => 9,
        default => 10,
    };
}

function mixed_cases($s) {
    return match ($s) {
        '1' => 'string', 1 => 'integer', '2' => 'second', '3' => 'third',
        4 => 'fourth', 'a' => 'a', 'b' => 'b', 'c' => 'c', default => 'other',
    };
}

function string_reference(&$s) {
    return match ($s) {
        'first' => 1, 'last' => 2, 'a' => 3, 'b' => 4, default => 5,
    };
}

function temporary_subject($s) {
    return match (strtolower($s)) {
        'same' => 1, 'some' => 2, 'test' => 3, 'done' => 4, default => 5,
    };
}

function undefined_comparison($s, $missing) {
    if ($missing) unset($s);
    return 'x' === $s;
}

for ($i = 0; $i < 350; ++$i) {
    $key = $i % 2 ? 'alpha' : 'none';
    literal_branches($key);
    literal_results($key);
    string_cases($key);
    mixed_cases($key);
    string_reference($key);
    temporary_subject($key);
    undefined_comparison($key, false);
}

foreach ([null, false, true, 0, 1, -17, 1.0, NAN, [], new stdClass(), '', '0', '00',
          '1', 'b', "a\0b", "b\0a", "\xff", 'alpha', 'first', 'beta', 'delta', 'gamma',
          substr('xalpha', 1), str_repeat('x', 4097)] as $value) {
    var_dump(literal_branches($value), literal_results($value), string_cases($value),
        mixed_cases($value), string_reference($value));
}
foreach (['SAME', 'sOme', 'tEst', 'DONE', 'xxxx'] as $s) var_dump(temporary_subject($s));
set_error_handler(static function ($code, $message) { echo "$message\n"; });
var_dump(undefined_comparison('x', true));
restore_error_handler();
