<?php
function fiber_call($message) { echo $message, "\n"; }
$f = new Fiber(function () {
    fiber_call('start');
    $value = Fiber::suspend('first');
    fiber_call($value);
    try { Fiber::suspend('second'); }
    catch (Exception $e) { fiber_call($e->getMessage()); }
    return 'finished';
});
var_dump($f->start(), $f->resume('resumed'), $f->throw(new Exception('thrown')), $f->getReturn());
function suspended_silence() {
    trigger_error('silenced before suspension', E_USER_WARNING);
    Fiber::suspend();
    trigger_error('silenced after suspension', E_USER_WARNING);
}
$silenced = new Fiber(function () { @suspended_silence(); });
$silenced->start();
fiber_call('outside silence');
$silenced->resume();
fiber_call('silence restored');

$outer = new Fiber(function () {
    $inner = new Fiber(function () {
        Fiber::suspend();
        fiber_call('inner resumed');
    });
    $inner->start();
    Fiber::suspend();
    fiber_call('outer resumed');
    $inner->resume();
    fiber_call('outer restored');
});
$outer->start();
$size = ini_get('fiber.stack_size');
ini_set('fiber.stack_size', '262144');
var_dump(ini_set('zend.reserved_stack_size', '65536'));
$outer->resume();
ini_set('fiber.stack_size', $size);
fiber_call('main restored');
