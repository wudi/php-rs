<?php
// A constructor owns its receiver before the argument call. On an exception
// the argument must run exactly once and a failed object must not be destroyed.
class Delivery {
    public static int $released = 0;
    public function __construct(public int $id, public string $tag) {
        if ($id === 141) throw new RuntimeException("ctor");
    }
    public function __destruct() { ++self::$released; }
}
class Producer {
    public int $calls = 0;
    public function read() {
        $id = ++$this->calls;
        if ($id === 142) throw new RuntimeException("argument");
        return $id;
    }
    public function make($tag) { return new Delivery($this->read(), $tag); }
}
$source = new Producer;
for ($i = 0; $i < 160; ++$i) {
    try {
        $d = $source->make("row");
        unset($d);
    } catch (RuntimeException $e) {
        echo $e->getMessage(), ' ', $e->getTrace()[1]['function'], "\n";
    }
}
var_dump($source->calls, Delivery::$released);

// Inspection after a native receive must see the original positional tail,
// even when the local array has been changed.
function traceTail() { return debug_backtrace(0, 2)[1]['args']; }
function gatherValues($inspect, int ...$values) {
    $values[] = 99;
    return $inspect ? [func_num_args(), $values, traceTail()] : $values;
}
function sendValues($inspect, $last) { return gatherValues($inspect, 1, 2, $last); }
function emptyValues() { return gatherValues(false); }
function wrappedValue($v) { return $v; }
function nestedValues($v) { return gatherValues(false, wrappedValue($v)); }
for ($i = 0; $i < 180; ++$i) {
    $a = sendValues(false, $i);
    $b = emptyValues();
    $c = nestedValues($i);
}
var_dump($a, $b, $c, sendValues(true, '4'), gatherValues(true, label: 8));
try { sendValues(false, []); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
function bumpValues(&...$xs) { foreach ($xs as &$x) ++$x; }
function bumpPair(&$x, &$y) { bumpValues($x, $y); }
$x = $y = 0;
for ($i = 0; $i < 100; ++$i) bumpPair($x, $y);
var_dump($x, $y);

// A short framed call may suspend, reenter its caller or consume a temporary.
class BaseSink {
    public function send($value) { return $this->accept([$value], $value); }
    private function accept($list, $value) {
        static $seen = 0;
        ++$seen;
        if ($value === 'pause') Fiber::suspend($list);
        if ($value === 'again') return $this->send('nested');
        return [static::class, $seen, $list, $value];
    }
}
class Sink extends BaseSink {}
$sink = new Sink;
for ($i = 0; $i < 160; ++$i) $sink->send($i);
$fiber = new Fiber(fn() => $sink->send('pause'));
var_dump($fiber->start(), $sink->send('again'));
$fiber->resume();
var_dump($fiber->getReturn());
