<?php
function relayValue($v) { return $v; }
function &relayReference(&$v) { return $v; }
function makeValue($v) { return ['item' => $v]; }
function fallibleValue($v) {
    if ($v < 0) throw new Exception("stopped");
    return $v + 10;
}
class ReturnWitness {
    function __construct(public $what) {}
    function __destruct() { echo "drop $this->what\n"; }
}
function withWitness($x) {
    $guard = new ReturnWitness('callee');
    return makeValue($x);
}
function collectValues($x) {
    $result = new ReturnWitness('caller');
    $result = withWitness($x);
    var_dump($result);
    $copy = $result;
    $result = relayValue($result);
    $result['item'] = 7;
    var_dump($copy, $result);
    $target =& $alias;
    $target = fallibleValue($x);
    $source = 19;
    $copy = relayReference($source);
    $linked =& relayReference($source);
    $source = 23;
    var_dump($copy, $linked, $alias);
    try {
        $target = fallibleValue(-1);
    } catch (Exception $e) {
        var_dump($e->getMessage(), $alias);
    }
    $a = $b = relayValue('chain');
    $call = 'makeValue';
    $result = $call($a);
    var_dump($result, $b);
}
collectValues(2);
function receiveYield($input) {
    $v = relayValue($input);
    yield $v;
    $v = makeValue($v);
    yield $v;
}
var_dump(iterator_to_array(receiveYield(13)));
$f = new Fiber(function () {
    $v = relayValue(Fiber::suspend('pause'));
    $v = makeValue($v);
    return $v;
});
var_dump($f->start());
$f->resume('resumed');
var_dump($f->getReturn());
