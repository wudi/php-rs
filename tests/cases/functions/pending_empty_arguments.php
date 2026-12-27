<?php
class EmptyReceiver {
    public int $hits = 0;
    public bool $fail = false;
    function nextValue(int $step = 2) {
        $this->hits += $step;
        if ($this->fail) throw new LogicException('interrupted');
        return [static::class, $this->hits, func_num_args()];
    }
    static function label() { return static::class; }
    function &slot() { return $this->hits; }
}
class DerivedReceiver extends EmptyReceiver {}

function pendingEmpty($o, $args) { return $o->nextValue(...$args); }
function pendingLabel($args) { return DerivedReceiver::label(...$args); }
function pendingOuter($o) { return $o->nextValue($o->nextValue(...[])[1] % 3); }

$o = new DerivedReceiver;
for ($i = 0; $i < 180; ++$i) {
    $r = pendingEmpty($o, []);
    $s = pendingLabel([]);
}
var_dump($r, $s, pendingEmpty($o, [3]), pendingEmpty($o, ['step' => 4]));
$o->fail = true;
try {
    pendingEmpty($o, []);
} catch (LogicException $e) {
    var_dump($e->getMessage(), array_column($e->getTrace(), 'function'));
}
$o->fail = false;
$slot =& $o->slot(...[]);
$slot = 5;
var_dump(pendingOuter($o), $slot, pendingEmpty(new EmptyReceiver, []));
try {
    pendingEmpty($o, [[]]);
} catch (TypeError $e) {
    echo get_class($e), "\n";
}
var_dump(pendingEmpty($o, []));
