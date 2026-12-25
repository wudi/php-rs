<?php
function comparePair($a, $b) {
    $flags = 0;
    if ($a == $b) $flags |= 1;
    if ($a != $b) $flags |= 2;
    if ($a < $b) $flags |= 4;
    if ($a <= $b) $flags |= 8;
    return [$flags, $a == $b, $a != $b, $a < $b, $a <= $b];
}

function dynamicLabel($value, $first, $second) {
    switch ($value) {
        case $first: return 1;
        case $second: return 2;
        case '1e2': return 3;
        default: return 4;
    }
}

function temporaryOperands($a, $b) {
    $result = [$a[0] == $b[0], $a[0] < $b[0]];
    if ($a[0] != '') $result[] = $a[0];
    switch ($a[0]) {
        case $b[0]: $result[] = 'first'; break;
        case $b[1]: $result[] = 'second'; break;
        default: $result[] = 'none';
    }
    return $result;
}

for ($i = 0; $i < 100; ++$i) {
    comparePair('a', 'b');
    dynamicLabel('b', 'a', 'b');
    temporaryOperands(['v'], ['u', 'v']);
}

foreach ([
    ['01', '1'], ['1e2', '100'], [" +0.0\t", '-0'], ['0e17', '0e2'],
    ['9223372036854775808', '9223372036854775809'], ['1e500', '2e500'],
    ["a\0b", "a\0c"], ["\xff", 'z'], ['', '0'], ['1x', '1'], ['  ', ''],
    [str_repeat('x', 64), str_repeat('x', 64)], ['100', 'other'],
    [1.0, 1], [NAN, NAN], [null, ''], [false, '0'], [1, '01'], [[1], [1]],
] as [$a, $b]) {
    echo json_encode([comparePair($a, $b), dynamicLabel($a, $b, 'missing')]), "\n";
    if (is_string($a) && is_string($b)) {
        echo bin2hex(serialize(temporaryOperands([$a], [$b, $a]))), "\n";
    }
}

// Replacing the subject during label evaluation must affect the next case.
function changeSubject(&$subject, $label) {
    $subject = '00042';
    return $label;
}
function liveSubject(&$value) {
    switch ($value) {
        case changeSubject($value, 'miss'): return 'bad';
        case '42': return 'changed';
        default: return 'default';
    }
}
for ($i = 0; $i < 100; ++$i) {
    $value = 'before';
    $result = liveSubject($value);
}
var_dump($result, $value);

function undefinedOperand($other, $defined) {
    if ($defined) $s = '0';
    if ($s != $other) return 'different';
    return 'equal';
}
for ($i = 0; $i < 100; ++$i) undefinedOperand('1', true);
set_error_handler(function ($level, $message, $file, $line) {
    echo "$level $message $line\n";
    return true;
});
var_dump(undefinedOperand('', false));
restore_error_handler();

function literalComparisons($row) {
    $flags = 0;
    if ('' != $row[0]) $flags |= 1;
    if ($row[0] == "a\0b") $flags |= 2;
    if ('1e2' == $row[0]) $flags |= 4;
    if ($row[0] < 10) $flags |= 8;
    if (10.5 <= $row[0]) $flags |= 16;
    return [$flags, $row[0] == '', 'abc' != $row[0], 5 == $row[0], $row[0] != 1.5];
}
for ($i = 0; $i < 100; ++$i) literalComparisons(['abc']);
foreach (['', 'abc', "a\0b", '100', '0', 5, 1.5, NAN, null, true, false, [1]] as $item) {
    echo json_encode(literalComparisons([$item])), "\n";
}
