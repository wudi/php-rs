<?php
function produceArg($v) { return $v; }
function addArgs($a, $b) { return $a + $b; }
function gatherArgs($first, $second, ...$rest) {
    return [$first, $second, $rest, func_get_args()];
}
function &sharedArg() {
    static $value = 41;
    return $value;
}
function changeArg(&$value) {
    $value = 'changed';
}
function stopArg() { throw new Exception('stopped'); }
class ArgumentWitness {
    function __construct(public $name) {}
    function __destruct() { echo 'drop ', $this->name, "\n"; }
}
class ArgumentReceiver {
    function __call($name, $args) { return [$name, $args]; }
    function pair($first, $second) { return [$first, $second]; }
}
function witnessArg($name) { return new ArgumentWitness($name); }
function passArgs($receiver) {
    $dynamic = 'gatherArgs';
    $closure = fn($i) => $i + 1;
    $sum = 0;
    for ($i = 0; $i < 2049; ++$i) {
        $sum += addArgs(addArgs($i, 1), addArgs($i, 2));
    }
    var_dump($sum);
    var_dump($dynamic(produceArg(1), $closure(2), ...[4], tail: produceArg(5)));
    var_dump(gatherArgs(second: produceArg(2), first: produceArg(1)));
    var_dump($receiver->pair(produceArg('a'), produceArg(['b'])));
    var_dump(produceArg($receiver->magic(produceArg(5), extra: produceArg(6))));
    var_dump(strlen(produceArg('bytes')));
    $copy = gatherArgs(sharedArg(), produceArg(null));
    changeArg(sharedArg());
    var_dump($copy, sharedArg());
    set_error_handler(function ($level, $message) {
        echo $message, "\n";
        var_dump(addArgs(produceArg(3), produceArg(7)));
        return true;
    });
    changeArg(witnessArg('temporary'));
    restore_error_handler();
    try {
        gatherArgs(witnessArg('first'), stopArg(), witnessArg('skipped'));
    } catch (Exception $e) {
        echo $e->getMessage(), "\n";
    }
}
passArgs(new ArgumentReceiver);
$fiber = new Fiber(fn() => gatherArgs(produceArg('one'), produceArg(Fiber::suspend('pause'))));
var_dump($fiber->start());
$fiber->resume('two');
var_dump($fiber->getReturn());
