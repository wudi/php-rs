<?php
function prefixValue($a, $b, $c, $d, $e, $f, $g, $h) {
    return $a + $h;
}
function prefixRef($a, $b, $c, $d, $e, $f, $g, &$h) {
    $h += $a;
    return $h;
}
function prefixVariadic($a, $b, $c, $d, $e, $f, $g, &...$tail) {
    $tail[0] += 2 * $a;
    return $tail[0];
}
function invokePrefix($fn, $n) {
    $last = 8;
    $result = $fn($n, 2, 3, 4, 5, 6, 7, $last);
    return [$result, $last];
}
$closure = function ($a, $b, $c, $d, $e, $f, $g, &$h) {
    return $h -= $a;
};
$sum = 0;
for ($i = 0; $i < 300; ++$i) {
    foreach (['prefixValue', 'prefixRef', 'prefixVariadic', $closure, 'prefixValue'] as $fn) {
        [$result, $last] = invokePrefix($fn, $i);
        $sum += $result + $last;
    }
}
var_dump($sum);

class PrefixReceiver {
    function __construct($a, &$b) { $b += $a; }
    function accept($a, &$b = null) { return $b = $a + 1; }
    static function add($a, &$b) { $b += $a; }
}
function checkPrefix($x) {
    $v = 0;
    $obj = new PrefixReceiver($x, $v);
    $before = $obj->accept($x);
    $obj->accept($v, $x);
    PrefixReceiver::add($x, $v);
    return [$before, $x, $v];
}
for ($i = 0; $i < 300; ++$i) {
    $last = checkPrefix($i);
}
var_dump($last);

function invokeMissing($fn, $defined) {
    if ($defined) {
        $last = 7;
    }
    return $fn(1, 2, 3, 4, 5, 6, 7, $last);
}
set_error_handler(function ($level, $message) {
    echo $message, "\n";
    return true;
});
foreach ([true, false, true] as $defined) {
    var_dump(invokeMissing('prefixValue', $defined));
}
restore_error_handler();
