<?php
function changingInputs($mode) {
    $v = 30;
    $items = ['a' => 1, 8 => 2, 'b' => &$v, 11 => 4];
    unset($items[8]);
    $cb = function ($value) use (&$items, &$v) {
        $v++;
        array_shift($items);
        $items[] = $value * 10;
        return $value;
    };
    if ($mode === 'map') {
        $out = array_map($cb, $items);
    } else {
        $out = array_reduce($items, fn($acc, $value) => [...$acc, $cb($value)], []);
    }
    var_dump($out, $items, $v);
}
changingInputs('map');
changingInputs('reduce');

$input = ['a' => 2, 'b' => 5, 8 => 1];
var_dump(array_filter($input, fn($k) => $k !== 'b', ARRAY_FILTER_USE_KEY));
var_dump(array_filter($input, fn($v, $k) => $v > 1 && $k !== 'a', ARRAY_FILTER_USE_BOTH));
var_dump(array_find_key($input, fn($v, $k) => $v === 5));
set_error_handler(function ($level, $message) {
    echo $level, ' ', $message, "\n";
    var_dump(array_reduce([1, 2], fn($a, $b) => $a + $b, 0));
});
function warnedFilter(&$value) { return ++$value > 2; }
var_dump(array_filter($input, 'warnedFilter'), $input);
restore_error_handler();

$work = function ($n) {
    return array_map(function ($value) use ($n) {
        $resumed = Fiber::suspend([$value, $n]);
        return $resumed + $n + $value;
    }, ['x' => 2, 'y' => 4]);
};
$a = new Fiber($work);
$b = new Fiber($work);
var_dump($a->start(1), $b->start(10));
var_dump($a->resume(3), $b->resume(30));
$a->resume(5);
$b->resume(50);
var_dump($a->getReturn(), $b->getReturn());

var_dump(array_map(fn($a, $b = 7) => [$a, $b], [3, 4]));
var_dump(array_map(fn($a, int $b) => [$a, $b], [2], ['3']));
try {
    array_map(fn($a, int $b) => [$a, $b], [2], ['bad']);
} catch (TypeError $e) {
    echo get_class($e), "\n";
}
try {
    array_map(fn($a, $b) => [$a, $b], [2]);
} catch (ArgumentCountError $e) {
    echo get_class($e), "\n";
}

function extraArg($v) {
    var_dump(func_num_args(), func_get_args(), func_get_arg(1), debug_backtrace(0, 1)[0]['args']);
    return $v > 1;
}
var_dump(array_filter([10 => 1, 'name' => 2, 17 => 3], 'extraArg', ARRAY_FILTER_USE_BOTH));
var_dump(array_map('extraArg', [2, 3], [11, 'key']));

function scalarTail($a) {
    $local = $a + 1;
    return [$local, func_num_args(), func_get_args(), debug_backtrace(0, 1)[0]['args']];
}
foreach ([null, false, 0, 4.5, "x", [3], true, -45] as $extra) {
    var_dump(scalarTail(8, $extra));
}
$parked = new Fiber(function () {
    return array_filter([40 => 1], function ($v) {
        Fiber::suspend(func_get_args());
        var_dump(func_get_args(), debug_backtrace(0, 1)[0]['args']);
        return true;
    }, ARRAY_FILTER_USE_BOTH);
});
var_dump($parked->start(), scalarTail(5, 39));
$parked->resume();
var_dump($parked->getReturn());

$parked = new Fiber(static function () {
    return array_map(static function ($value) {
        Fiber::suspend(func_get_arg(1));
        var_dump(func_get_args(), debug_backtrace(0, 1)[0]['args']);
        return $value;
    }, [1, 2], ['key', ['nested']]);
});
var_dump($parked->start());
gc_collect_cycles();
var_dump($parked->resume());
$parked->resume();
var_dump($parked->getReturn());

class ExtraArgument {
    public function __destruct() { echo "drop extra\n"; }
}
try {
    array_map(static function ($value) {
        var_dump($value, func_get_arg(1) instanceof ExtraArgument);
        throw new Exception('stop');
    }, [1], [new ExtraArgument]);
} catch (Exception $e) {
    echo "caught ", $e->getMessage(), "\n";
}
