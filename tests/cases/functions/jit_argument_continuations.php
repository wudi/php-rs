<?php
// Resume a nested argument exactly once, even when a child or the outer
// call has to run PHP. A discarded temporary can run a destructor too.
class ArgumentProbe {
    public int $calls = 0;
    public function read($v) {
        ++$this->calls;
        if ($v === 'trace') {
            echo debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS, 2)[1]['function'], "\n";
        }
        if ($v === 'throw') throw new Exception('child');
        if ($v === 'object') return new class {
            public function __destruct() { echo "drop\n"; }
        };
        return $v;
    }
}
function checkValue($probe, $value) {
    return assert(false !== $probe->read($value), 'outer');
}
function describeValue($probe, $value) {
    return is_numeric($probe->read($value) === 'ok');
}
$probe = new ArgumentProbe;
for ($i = 0; $i < 200; ++$i) {
    checkValue($probe, 'ok');
    describeValue($probe, 'ok');
}
foreach (['trace', false, 'throw', 'object', 'ok'] as $value) {
    try { var_dump(checkValue($probe, $value)); }
    catch (Throwable $e) { echo get_class($e), ' ', $e->getMessage(), "\n"; }
}
var_dump(describeValue($probe, 'trace'), $probe->calls);

function consumeValues($prefix, $array, $tail) {
    return [$prefix, $array, $tail];
}
function sendValues($target, $x, $tail) {
    static $n = 0;
    return $target(++$n, ['a' => $x, 'b' => $x], $tail);
}
for ($i = 0; $i < 200; ++$i) $last = sendValues('consumeValues', $i, 'end');
var_dump($last);
function changeTail($prefix, $array, &$tail) {
    $tail = $array['b'];
    return [$prefix, $tail];
}
var_dump(sendValues('changeTail', 17, 0));
