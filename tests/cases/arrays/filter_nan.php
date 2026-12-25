<?php
$warnings = 0;
set_error_handler(function ($level, $message) use (&$warnings) {
    ++$warnings;
    echo $level, ' ', $message, "\n";
    return true;
});
$n = NAN;
$values = ['head'=>1, 3=>0, 8=>NAN, 'ref'=>&$n, 'tail'=>true];
var_dump(array_keys(array_filter($values)), array_keys(array_filter($values, fn($v) => $v)));
$rows = [['v'=>true], ['v'=>NAN], ['v'=>false]];
foreach ([fn($r) => $r['v'], fn($r) => $r['v'] && $r['v'], fn($r) => $r['v'] || $r['v']] as $test) {
    var_dump(array_keys(array_filter($rows, $test, ARRAY_FILTER_USE_BOTH)));
}
echo "warnings=", $warnings, "\n";
restore_error_handler();
foreach ([null, fn($v) => $v] as $test) {
    $input = [1, NAN, 0, 3];
    set_error_handler(function () use (&$input) { $input = []; return true; });
    var_dump(array_keys(array_filter($input, $test)), $input);
    restore_error_handler();
}
set_error_handler(function () { throw new Exception('stop'); });
try {
    array_filter([1, NAN, 2], function ($v) { echo "visit\n"; return $v; });
} catch (Exception $e) { echo $e->getMessage(), "\n"; }
restore_error_handler();

function &readNaN($v) { global $result; return $result; }
$result = NAN;
set_error_handler(function () { global $result; $result = 0; });
var_dump(array_filter([1, 2, 3], 'readNaN'));
restore_error_handler();
foreach ([false, true] as $useCallback) {
    $nan = NAN;
    $a = ['x' => false, 'gone' => 1, 11 => true, 'flip' => &$nan, 'last' => &$nan];
    unset($a['gone']);
    set_error_handler(function () use (&$a, &$nan) {
        unset($a['x'], $a['flip']);
        $a[] = 10;
        $nan = 0;
    });
    var_dump(array_filter($a, $useCallback ? fn($v) => $v : null), $a);
    restore_error_handler();
}
