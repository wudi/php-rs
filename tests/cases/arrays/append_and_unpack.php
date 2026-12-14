<?php
// An unpacked reference still aliases its other owners. A sole owner is copied.
$live = 7;
$single = 8;
$packed = [&$live, 1, &$single, 2];
unset($single, $packed[1]);
$mixed = ['value' => &$live, 9 => 'nine', '09' => 9, 12 => &$live];
$a = ['start', ...$packed, 'end'];
$b = [...$mixed, ...$packed];
$live = 11;
var_dump($a, $b, ReflectionReference::fromArrayElement($a, 2) === null);
$b[1]++;
var_dump($live, $a[1], $b['value']);
$c = [...$mixed, ...['value' => 3]];
var_dump($live, $c);
$blank = [3];
unset($blank[0]);
var_dump([...$blank], [...$blank, 'x'], [5 => 0, ...$packed]);

function appendValues() {
    $row = [];
    for ($i = 0; $i < 40; $i++) {
        $row[] = $i;
        $row[] = $i + 1;
        $row[] = 'ok';
    }
    $copy = $row;
    $row[] = $row;
    $row[] = [$copy[0]];
    var_dump(count($copy), $row[120] === $copy, $row[121]);
    unset($row[121], $row[120], $row[2]);
    $row[] = 99;
    var_dump(array_key_last($row), count($row), $row[122]);
    $alias =& $row;
    $alias[] = 100;
    var_dump($row[123]);
}
appendValues();

$max = [PHP_INT_MAX => 42];
try {
    $max[] = str_repeat('x', 8);
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
try {
    $next = [PHP_INT_MAX - 1 => 42, ...$packed];
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
var_dump($max);

function &yieldReferences(&$value) {
    yield 'first' => $value;
    $value = 'second';
    yield '7' => $value;
}
$word = 'first';
$snapshots = [...yieldReferences($word)];
$word = 'last';
var_dump($snapshots);
