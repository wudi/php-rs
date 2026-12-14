<?php
function leafAdd($value, $bias = 2) {
    $sum = $value + $bias;
    return $sum;
}
function leafMul(int $value, int $factor = 3): int {
    return $value * $factor;
}
function leafObserve($value) {
    return [func_num_args(), func_get_args(), debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS, 1)[0]['function']];
}
function leafInvoke($target, $input) {
    return $target($input);
}
function warmLeaf($target) {
    $total = 0;
    for ($i = 0; $i < 600; ++$i) {
        $total += leafInvoke($target, $i);
    }
    return $total;
}
var_dump(warmLeaf('leafAdd'), warmLeaf('leafMul'));
foreach (['leafAdd', '\\LEAFADD', 'leafMul', 'leafObserve'] as $fn) {
    foreach ([5, '6', 1.0, [], 7] as $arg) {
        try {
            var_dump(leafInvoke($fn, $arg));
        } catch (TypeError $e) {
            echo get_class($e), " ", $e->getTrace()[0]['function'], "\n";
        }
    }
}
var_dump(is_float(leafInvoke('leafAdd', PHP_INT_MAX)));
try {
    leafInvoke('leafMul', PHP_INT_MAX);
} catch (TypeError $e) {
    echo "return type checked\n";
}
function leafRef(&$value) {
    $value += 7;
    return $value;
}
function changeLeaf($fn, $x) {
    $v = $fn($x);
    return [$v, $x];
}
for ($i = 0; $i < 300; ++$i) {
    $row = changeLeaf('leafAdd', $i);
}
var_dump($row, changeLeaf('leafRef', 10), changeLeaf('leafAdd', 10));
class LeafCounter {
    public $writes = 0;
}
function leafWrite($obj) {
    $obj->writes++;
    return $obj->writes;
}
$obj = new LeafCounter;
for ($i = 0; $i < 300; ++$i) {
    leafInvoke('leafWrite', $obj);
}
var_dump($obj->writes, leafInvoke('leafAdd', 4));

function leafDefault($data = ['first']) { return $data; }
function leafZero($fn) { return $fn(); }
for ($i = 0; $i < 300; ++$i) {
    $copy = leafZero('leafDefault');
    $copy[] = $i;
}
var_dump(leafZero('leafDefault'));
try {
    leafZero('leafAdd');
} catch (ArgumentCountError $e) {
    echo get_class($e), " ", $e->getTrace()[0]['function'], "\n";
}
function leafExtra($fn) { return $fn(4, 5, 6); }
var_dump(leafExtra('leafAdd'));
set_error_handler(function ($level, $message) {
    echo $message, " ", debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS, 2)[1]['function'], "\n";
    return true;
});
var_dump(leafInvoke('leafAdd', '9x'));
restore_error_handler();
var_dump(leafInvoke('leafAdd', 9));
