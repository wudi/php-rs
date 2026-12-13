<?php
function dispatchAdd($x) { return $x + 11; }
function dispatchSub($x) { return $x - 11; }
function dispatchRef(&$x) { return ++$x; }
class DispatchMethods {
    public static function run($x) { return $x * 3; }
}
function invokeSite($fn, $arg) {
    return [$fn($arg), $arg];
}
$targets = [
    'dispatchAdd', 'DISPATCHADD', '\\dispatchAdd', 'dispatchSub',
    'dispatchRef', 'dispatchRef', 'abs', 'DispatchMethods::run',
    [DispatchMethods::class, 'run'], fn($x) => $x * 5,
    'dispatchAdd', 'dispatchBad', 'dispatchSub',
];
$total = $errors = 0;
for ($i = 0; $i < 400; ++$i) {
    foreach ($targets as $fn) {
        try {
            [$result, $value] = invokeSite($fn, -$i);
            $total += $result + $value;
        } catch (Error $e) {
            ++$errors;
        }
    }
}
var_dump($total, $errors);
function changeTarget(&$fn) {
    $fn = 'dispatchSub';
    return 2;
}
for ($i = 0; $i < 3; ++$i) {
    $fn = 'dispatchAdd';
    var_dump($fn(changeTarget($fn)), $fn(x: 2), $fn(...[2]));
}

function dispatchArgs($x, $y = 9) {
    return [func_get_args(), $x + $y];
}
function dispatchGenerator($x) {
    yield $x;
}
function dispatchThrow($x) {
    throw new Exception((string) $x);
}
for ($i = 0; $i < 3; ++$i) {
    $fn = 'dispatchArgs';
    var_dump($fn($i));
    $fn = 'dispatchGenerator';
    var_dump(iterator_to_array($fn($i)));
    $fn = 'dispatchThrow';
    try {
        $fn($i);
    } catch (Exception $e) {
        echo $e->getMessage(), "\n";
    }
}

function dispatchA($x) { return $x + 1; }
function dispatchB($x) { return $x - 1; }
$mutable = 'dispatchA';
for ($i = 0; $i < 6; ++$i) {
    $mutable[8] = $i % 2 ? 'B' : 'A';
    var_dump($mutable(10));
}
