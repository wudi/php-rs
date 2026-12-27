<?php
// Warm the dispatch with one class, then alternate incompatible layouts.
class FirstTarget {
    function visit($n) { return $n + 1; }
}
class OptionalTarget {
    function visit($n, $offset = 13) { return $n + $offset; }
}
class ShortTarget {
    function visit() { return 100 + func_num_args(); }
}
class RefTarget {
    function visit(&$n) { return ++$n; }
}
class MagicTarget {
    function __call($name, $args) { return $args[0] + strlen($name); }
}
class SwitchingTarget {
    public int $calls = 0;
    function visit($n) {
        ++$this->calls;
        if ($n < 0) throw new Exception((string)$this->calls);
        return $n * 2;
    }
}
function invokeTarget($target, $n) {
    $value = $target->visit($n);
    return $value + $n;
}
$first = new FirstTarget;
for ($i = 0; $i < 150; ++$i) invokeTarget($first, $i);
$switch = new SwitchingTarget;
$targets = [$first, new OptionalTarget, new ShortTarget, new RefTarget, new MagicTarget, $switch];
$sum = 0;
for ($i = 0; $i < 300; ++$i) {
    foreach ($targets as $target) {
        try {
            $sum += invokeTarget($target, $i >= 150 && $i < 160 ? -1 : $i);
        } catch (Exception $e) {
            echo $e->getMessage(), '/', $e->getTrace()[1]['function'], "\n";
        }
    }
}
var_dump($sum, $switch->calls);

class LazyProperty {
    public int $calls = 0;
    public mixed $cached = null;
    function load() { return 'value' . ++$this->calls; }
    function read(): string { return $this->cached ??= $this->load(); }
    function fallback() { return $this->cached ?? $this->load(); }
}
class HookedProperty extends LazyProperty {
    public mixed $cached { get { return $this->load(); } }
}
function readProperty($o) { return [$o->read(), $o->fallback()]; }
$lazy = new LazyProperty;
for ($i = 0; $i < 300; ++$i) readProperty($lazy);
foreach ([null, '', 0, false, 42, []] as $next) {
    $lazy->cached = $next;
    try { var_dump(readProperty($lazy)); } catch (TypeError $e) { echo "type\n"; }
}
$ref =& $lazy->cached;
$ref = null;
var_dump(readProperty($lazy), $ref, $lazy->calls, readProperty(new HookedProperty));
