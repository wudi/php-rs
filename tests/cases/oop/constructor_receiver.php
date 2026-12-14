<?php
// The caller's NEW result and the constructor frame each own one receiver.
class Receiver {
    function __construct($mode = null) {
        debug_zval_dump($this);
        $alias = $this;
        debug_zval_dump($this);
        unset($alias);
        if ($mode === 'suspend') {
            Fiber::suspend(WeakReference::create($this));
            debug_zval_dump($this);
        } elseif ($mode === 'fail') {
            throw new Exception('failed');
        }
    }
    function __destruct() { echo "destroy\n"; }
}
class ChildReceiver extends Receiver {}
function makeReceiver($mode) {
    return new ChildReceiver($mode);
}
foreach ([null, 'fail', null] as $mode) {
    try {
        $obj = makeReceiver($mode);
        debug_zval_dump($obj);
        unset($obj);
    } catch (Exception $e) {
        echo $e->getMessage(), "\n";
    }
}
$obj = new Receiver(mode: 'named');
$obj->__construct();
unset($obj);
new Receiver(...['unpack']);
$fiber = new Fiber(fn() => makeReceiver('suspend'));
$watch = $fiber->start();
var_dump($watch->get() instanceof ChildReceiver);
$fiber->resume();
unset($fiber);
var_dump($watch->get());
