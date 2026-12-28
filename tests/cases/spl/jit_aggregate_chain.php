<?php
class Layer implements IteratorAggregate {
    public int $reads = 0;
    public bool $fail = false;

    function __construct(public mixed $inner) {}

    #[ReturnTypeWillChange]
    public function getIterator() {
        ++$this->reads;
        if ($this->fail) throw new LogicException("read $this->reads");
        return $this->inner;
    }
}
class OverrideLayer extends Layer {
    public function getIterator(): Traversable { yield 'override' => $this->inner; }
}
class RefLayer implements IteratorAggregate {
    function __construct(private Traversable $inner) {}
    public function &getIterator(): Traversable { return $this->inner; }
}
class NativeItems extends ArrayIterator {}
class NativePeriod extends DatePeriod {}
class CustomPeriod extends NativePeriod {
    public function getIterator(): Iterator { yield 'custom' => 42; }
}
function collectItems($items) {
    $out = [];
    foreach ($items as $key => $value) {
        $out[$key] = $value instanceof DateTimeInterface ? $value->format('Y-m-d') : $value;
    }
    return $out;
}
$leaf = new Layer(new NativeItems(['a' => 2, 'b' => 3]));
$root = new Layer($leaf);
for ($i = 0; $i < 96; ++$i) $values = collectItems($root);
var_dump($values, $root->reads, $leaf->reads);
foreach ([false, true] as $fail) {
    $leaf->inner = new stdClass;
    $leaf->fail = $fail;
    try {
        collectItems($root);
    } catch (Throwable $e) {
        echo $e::class, ' ', $e->getMessage(), "\n";
    }
    var_dump($root->reads, $leaf->reads);
}
$leaf->fail = false;
$leaf->inner = new RefLayer(new NativeItems([1]));
try {
    var_dump(collectItems($root));
} catch (Throwable $e) {
    echo $e::class, ' ', $e->getMessage(), "\n";
}
$leaf->inner = new OverrideLayer(19);
var_dump(collectItems($root));
foreach ([NativePeriod::class, CustomPeriod::class] as $class) {
    $leaf->inner = new $class(new DateTimeImmutable('2001-03-01 UTC'), new DateInterval('P1D'), 2);
    var_dump(collectItems($root));
}
