<?php
function offsetValue($a, $i) { return $a[$i]; }
function offsetNext($a, $i) { return $a[$i + 1]; }
function offsetSet($a, $i) { return isset($a[$i]); }
function offsetFixed($a) { return $a[2]; }
function offsetLarge($a) { return isset($a[4096]) || isset($a[65537]); }
function offsetDefault($a, $i) { return $a[$i + 1] ?? 'absent'; }

$row = [null, false, str_repeat('ab', 8), [42], new stdClass];
$weak = WeakReference::create($row[4]);
for ($i = 0; $i < 240; ++$i) {
    $key = $i % 5;
    $copy = offsetValue($row, $key);
    if ($copy !== offsetNext($row, $key - 1)) echo "wrong copy\n";
    if (offsetSet($row, $key) !== ($key !== 0)) echo "wrong isset\n";
    $fixed = offsetFixed($row);
    if (offsetLarge($row)) echo "truncated index\n";
    $default = offsetDefault($row, $key);
}
var_dump(offsetLarge([65537 => true]));
unset($row[1], $row[4]);
var_dump($weak->get() === $copy, $fixed, $default);
unset($copy);
var_dump($weak->get(), offsetSet($row, 1), offsetDefault($row, 0));
$ref =& $row[2];
$old = offsetFixed($row);
$ref = null;
var_dump($old, offsetValue($row, 2), offsetSet($row, 2));
$nested = offsetValue($row, 3);
$nested[0] = 99;
var_dump($row[3][0], $nested[0]);
var_dump(offsetValue([-1 => 'negative'], -1), offsetValue(['2' => 'numeric'], '2'));
var_dump(offsetValue("abc", -1), offsetSet("abc", 3), offsetNext("abc", 0));
set_error_handler(function ($code, $message) { echo $message, "\n"; });
var_dump(offsetValue($row, 1), offsetValue($row, PHP_INT_MAX), offsetSet($row, -1));
restore_error_handler();
