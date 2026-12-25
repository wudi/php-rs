<?php
class FluentBase {
    public int $count = 0;

    public function advance(int $by): static {
        $this->count += $by;
        return $this;
    }
    public function select($value): static { return $value; }
    public function maybe($value): static|array|null { return $value; }
    public function copy(): static { return clone $this; }
    public static function accept($value): static { return $value; }
    public static function forward($value): static { return self::accept($value); }
    public function throughFinally($value): static {
        try { return $value; }
        finally { ++$this->count; }
    }
    public function &alias(&$value): static { return $value; }
}
class FluentChild extends FluentBase {}
class FluentLeaf extends FluentChild {}

$base = new FluentBase;
$child = new FluentChild;
$leaf = new FluentLeaf;
$bound = (function ($value): static { return $value; })->bindTo($child);
for ($i = 0; $i < 200; ++$i) {
    $receiver = $i % 2 ? $base : $child;
    $next = $receiver->advance(2)->advance(3);
    $other = $receiver->copy();
    $value = match ($i % 4) { 0 => null, 1 => [$i], 2 => $leaf, 3 => $receiver };
    if ($next !== $receiver || $other === $receiver || $other::class !== $receiver::class
        || $receiver->select($other) !== $other || $receiver->maybe($value) !== $value
        || $receiver->throughFinally($leaf) !== $leaf || $bound($child) !== $child
        || $receiver::forward($receiver) !== $receiver) {
        echo "bad return $i\n";
    }
}
var_dump($base->count, $child->count, $child->select($leaf) === $leaf);
foreach ([
    fn() => $child->select($base),
    fn() => $child->maybe($base),
    fn() => $child->throughFinally($base),
    fn() => FluentChild::accept($base),
    fn() => FluentChild::forward($base),
    fn() => $bound($base),
] as $bad) {
    try { $bad(); echo "missing error\n"; }
    catch (TypeError $e) { echo $e->getMessage(), "\n"; }
}
$slot = $leaf;
for ($i = 0; $i < 100; ++$i) {
    $ref =& $child->alias($slot);
    $ref = $i % 2 ? $child : $leaf;
}
var_dump($slot === $child, $child->count, FluentBase::forward($base) === $base);
