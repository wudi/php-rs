<?php
function keepCallback($f, $arg) { return [$f, $arg]; }
function applyCallback($x, $f) { return $f($x); }
class Binder {
    function __construct(public string $prefix) {}
    function bind($n, $copy) {
        return keepCallback(function ($x) use ($n, $copy) {
            return $this->prefix . ($n + $copy[0] + $x);
        }, ++$n);
    }
    function apply($x) {
        return applyCallback($x + 1, static fn($arg) => $arg + $x);
    }
}
$b = new Binder('bound/');
for ($i = 0; $i < 200; ++$i) {
    $input = [$i];
    [$fn, $arg] = $b->bind($i, $input);
    $input[0] = -1;
    if ($i === 50) $saved = $fn;
    $result = $b->apply($arg);
}
var_dump($saved(1), $fn(2), $arg, $result);

function captureMissing($flag) {
    if ($flag) $value = 7;
    return applyCallback(1, function ($n) use ($value) { return [$value, $n]; });
}
for ($i = 0; $i < 200; ++$i) captureMissing(true);
set_error_handler(function ($n, $msg) { echo $msg, "\n"; });
var_dump(captureMissing(false));
restore_error_handler();

function useReference(&$n) {
    return applyCallback(2, function ($x) use (&$n) { return $n += $x; });
}
$n = 1;
for ($i = 0; $i < 200; ++$i) useReference($n);
var_dump($n);
