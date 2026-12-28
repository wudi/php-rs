<?php
// The second SEND may have to resume after the closure is already owned.
function mapLocal($items, $bias, $alias) {
    if ($alias) $source =& $items;
    return array_map(static fn($v) => $v + $bias, $items);
}
function mapValues($items, $bias) {
    return array_map(static function ($v) use ($bias) {
        if ($v < 0) throw new DomainException("stop $bias");
        return $v + $bias;
    }, array_values($items));
}
function appendCapture(Closure $read, &$items) {
    $items[] = 99;
    return [$read(), $items];
}
function snapshot($items) {
    return appendCapture(static fn() => $items, $items);
}
for ($i = 0; $i < 180; ++$i) {
    $local = mapLocal(['k' => $i], 2, false);
    $values = mapValues(['k' => $i], 3);
    $pair = snapshot([$i]);
}
var_dump($local, $values, $pair, mapLocal([5], 7, true));
$n = 8;
$items = ['a' => &$n, 3 => 2];
$values = mapValues($items, 1);
$n = 12;
var_dump($values, mapLocal($items, 1, false));

// Throw first in the unary transform and then inside the callback.
foreach ([null, [3, -1, 0], ['back' => 7]] as $items) {
    try {
        var_dump(mapValues($items, 4));
    } catch (TypeError | DomainException $e) {
        echo $e::class, "\n";
    }
}
