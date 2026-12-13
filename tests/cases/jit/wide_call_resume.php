<?php
function wideLeaf($a, $b, $c, $d, $e, $f, $g, $h) {
    return match ($a) {
        'n' => count($b) + strlen($c) + $d + $e + $f + $g + $h,
        's' => strlen($c), default => $h,
    };
}
function wideParent($key, $items, $text) {
    return wideLeaf($key, $items, $text, 4, 5, 6, 7, 8);
}
class WideReceiver {
    public int $serial = 0;
    function read($a, $b, $c, $d, $e) { return $a + $b + $c + $d + $e; }
    static function combine($a, $b, $c, $d, $e, $f) { return $a + $b + $c + $d + $e + $f; }
    function bump() { $this->serial = $this->serial + 1; }
}
class OtherWideReceiver extends WideReceiver {
    function read($a, $b, $c, $d, $e) { return $a - $b - $c - $d - $e; }
}
function throughMethod($obj, $a) { return $obj->read($a, 2, 3, 4, 5); }
function throughStatic($a) { return WideReceiver::combine($a, 2, 3, 4, 5, 6); }
function beforeSize($obj, $text) { $obj->bump(); return strlen($text); }
function writeLast($a, $b, $c, $d, $e, $f, $g, &$h) { $h += $a + $g; }
function bindWide($last) { writeLast(1, 2, 3, 4, 5, 6, 7, $last); return $last; }
function allArgs($first, ...$more) { return func_get_args(); }
function nineArgs($v) { return allArgs(1, 2, 3, 4, 5, 6, 7, $v, 9); }
function namedArgs($v) { return wideLeaf('s', [], $v, 4, h: 8, g: 7, f: 6, e: 5); }
function warmCalls($obj, $text) {
    $values = [1, 2, 3];
    return wideParent('n', $values, $text) + throughMethod($obj, 1)
        + throughStatic(1) + beforeSize($obj, $text) + bindWide(2) + namedArgs($text);
}
$first = new WideReceiver;
$second = new OtherWideReceiver;
$total = 0;
for ($i = 0; $i < 300; ++$i) {
    $total += warmCalls($first, "ab\0c");
    nineArgs($i);
}
var_dump($total, $first->serial, warmCalls($second, 'z'), $second->serial);
class StringProbe {
    public function __toString(): string { echo "convert\n"; return 'text'; }
}
var_dump(beforeSize($first, new StringProbe), $first->serial);
try { beforeSize($first, []); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
var_dump($first->serial, wideParent('s', [], 'short'), wideParent('other', [], ''));
var_dump(nineArgs('last'), bindWide(9));
function lateFailure($ok) {
    if ($ok) { $last = 8; }
    return wideLeaf('n', [], '', 4, 5, 6, 7, $last);
}
for ($i = 0; $i < 100; ++$i) lateFailure(true);
set_error_handler(function ($level, $message) {
    echo $message, ' ', wideParent('n', [], 'nested'), "\n";
    return true;
});
var_dump(lateFailure(false));
restore_error_handler();
class WideConstruct {
    public $sum;
    function __construct($a, $b, $c, $d, $e) { $this->sum = $a + $b + $c + $d + $e; }
}
function callMany($fn, $v) {
    $instance = new WideConstruct(1, 2, 3, 4, $v);
    $n = $fn($v, 1, 2, 3, 4, 5);
    $ok = preg_match('/a/', 'ba', $matches, PREG_OFFSET_CAPTURE, 1);
    $s = sprintf('%s%s%s%s%s%s', 'a', 'b', 'c', 'd', 'e', 'f');
    return [$instance->sum, $n, $ok, $matches, $s];
}
$plus = 10;
$fn = fn($a, $b, $c, $d, $e, $f) => $plus + $a + $b + $c + $d + $e + $f;
for ($i = 0; $i < 300; ++$i) $result = callMany($fn, $i);
var_dump($result);
