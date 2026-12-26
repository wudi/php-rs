<?php
function transform($before, &$target, $after, &$last) {
    $target[] = 'first';
    $last[] = 'second';
    return [$before, $after, $target, $last];
}
function many(&$a, &$b, &$c, &$d, &$e, &$f, &$g, &$h) {
    $a = $c = $e = $g = 2;
    $b = $d = $f = $h = 3;
}
function increment(int &$n, int $copy) { return $n += $copy; }
function definedOnly(&$a, &$b) {
    $a = 6;
    return ++$b;
}
function outputBeforeThrow(&$a, $val) {
    $a = $val;
    throw new RuntimeException("stop");
}
class ReceiverSwap {
    public function replace(&$receiver, $snapshot) {
        $receiver = 'changed';
        return [$snapshot === $this, get_class($this)];
    }
}
function sampleFresh($i) {
    $v = [$i];
    $snapshot = transform($v, $v, $v, $v);
    many($a, $b, $c, $d, $e, $f, $g, $h);
    $obj = new ReceiverSwap();
    $receiver = $obj->replace($obj, $obj);
    $n = '7';
    $r = increment($n, $n);
    $u = definedOnly($x, $x);
    $ret = preg_match('/(aa)/', 'baac', $matches, PREG_OFFSET_CAPTURE);
    return [$snapshot, $v, [$a, $b, $c, $d, $e, $f, $g, $h], $obj, $receiver,
            $n, $r, $x, $u, $ret, $matches];
}
for ($i = 0; $i < 120; ++$i) $result = sampleFresh($i);
var_dump($result);

function driveFailure($ok) {
    $before = 8;
    if ($ok) return definedOnly($before, $valid);
    try { definedOnly($before, 2); } catch (Error $e) { echo $e->getMessage(), "\n"; }
    var_dump($before);
    try { outputBeforeThrow($fresh, 12); } catch (RuntimeException $e) { echo $e->getMessage(), "\n"; }
    var_dump($fresh);
}
for ($i = 0; $i < 100; ++$i) driveFailure(true);
driveFailure(false);

function waitForValue(&$target, $other) { return $target = $other; }
function suspendedArgument() {
    $v = 5;
    $r = waitForValue($v, Fiber::suspend($v + 1));
    return [$r, $v];
}
$fiber = new Fiber('suspendedArgument');
var_dump($fiber->start());
$fiber->resume(17);
var_dump($fiber->getReturn());
