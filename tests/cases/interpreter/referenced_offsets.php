<?php
function readOffset(&$s, &$i) { return $s[$i]; }
function readByteAt($s, &$i) { return $s[$i]; }
function peekOffset(&$s, &$i) { return $s[$i] ?? 'missing'; }
function offsetFlags(&$s, &$i) {
    if (isset($s[$i])) {
        return empty($s[$i]) ? 'empty' : 'set';
    }
    return empty($s[$i]) ? 'absent' : 'unexpected';
}
class ByteSource {
    public function __construct(public $text) {}
    function byte(&$i) { return $this->text[$i]; }
    function peek(&$i) { return $this->text[$i] ?? 'missing'; }
}
function offsetFromCall($s, &$i) { return substr($s, 1)[$i]; }
function leafByte($s, $i) { return $s[$i]; }
function forwardByte($s, $i) { return leafByte($s, $i); }
function offsetOfArray(&$a, &$k) { return $a[$k]; }
function loopOffset(&$s, &$i) {
    $n = 0;
    do { ++$n; ++$i; } while (isset($s[$i]));
    return $n;
}
$s = "a0\0\xff";
$source = new ByteSource($s);
$cell = 7;
$row = ['k' => &$cell, 0 => 4, 1 => null];
$sum = 0;
for ($n = 0; $n < 100; ++$n) {
    $i = $n & 3;
    $key = 'k';
    $sum += ord(readOffset($s, $i)) + ord(readByteAt($s, $i));
    $sum += ord($source->byte($i)) + ord(offsetFromCall('_' . $s, $i));
    $sum += ord(forwardByte($s, $i)) + ord(peekOffset($s, $i));
    $sum += ord($source->peek($i)) + strlen(offsetFlags($s, $i));
    $sum += offsetOfArray($row, $key);
    $i = 0;
    $sum += loopOffset($s, $i);
}
var_dump($sum, $i);
set_error_handler(function ($level, $message) {
    echo $message, "\n";
    return true;
});
foreach ([0, 1, 2, 3, 4, -1, -2, -4, -5, PHP_INT_MIN, PHP_INT_MAX,
          4294967296, -4294967300, '1', 'bad', 1.5, true, null, []] as $i) {
    try {
        echo offsetFlags($s, $i), ' ', bin2hex(peekOffset($s, $i)), ' ',
            bin2hex($source->peek($i)), ' ', bin2hex(readOffset($s, $i)), "\n";
    } catch (Throwable $e) {
        echo get_class($e), "\n";
    }
}
foreach (['k', 0, '0', 1, 2, 'missing'] as $key) {
    var_dump(offsetFlags($row, $key), peekOffset($row, $key), offsetOfArray($row, $key));
}
restore_error_handler();
$i = 9;
set_error_handler(function ($level, $message) use (&$i, &$s) {
    echo $message, "\n";
    $s = 'changed';
    $i = -1;
    return true;
});
var_dump(readOffset($s, $i), readOffset($s, $i), $s, $i);
restore_error_handler();
$key = 'k';
$value = offsetOfArray($row, $key);
$cell = 99;
var_dump($value, offsetOfArray($row, $key));

function packedRead($row, $i) { return $row[$i + 0]; }
function packedQuiet($row, $i) { return $row[$i + 0] ?? 'absent'; }
function packedHas($row, $i) { return isset($row[$i + 0]); }
function packedKey($row, $i) { return $row[(string)$i]; }
$packed = [3, 7, null, 'entry', ['value']];
$hits = 0;
for ($j = 0; $j < 150; ++$j) {
    $hits += packedRead($packed, $j & 1);
    $hits += packedHas($packed, $j % 5);
    $hits += strlen(packedQuiet($packed, 3));
    $hits += packedKey($packed, 0);
}
var_dump($hits);
set_error_handler(function ($level, $message) {
    echo $message, "\n";
    return true;
});
foreach ([-1, 0, 1, 2, 3, 4, 5, PHP_INT_MAX] as $i) {
    var_dump(packedRead($packed, $i), packedQuiet($packed, $i), packedHas($packed, $i));
}
$saved = packedRead($packed, 4);
$saved[0] = 'copy';
unset($packed[1]);
var_dump(packedRead($packed, 1), packedHas($packed, 1), packedQuiet($packed, 1), $packed[4]);
$packed[0] =& $cell;
$old = packedRead($packed, 0);
$cell = 101;
var_dump($old, packedRead($packed, 0), packedKey(['name' => 'hash'], 'name'));
restore_error_handler();
