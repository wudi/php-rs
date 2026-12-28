<?php
class CloneOwner {
    public int $number;
    public int $value {
        get => $this->number;
        set { $this->number = $value; }
    }

    public function __clone() {
        echo "clone\n";
        $this->value = $this->value + 1;
    }
}

// Cloning initializes the ghost. The clone and original keep the same
// typed source until the last owner disappears from both maps.
$reflection = new ReflectionClass(CloneOwner::class);
$number = 41;
$ghost = $reflection->newLazyGhost(function (CloneOwner $owner) use (&$number) {
    echo "init\n";
    $owner->number =& $number;
});
$copy = clone $ghost;
var_dump($reflection->isUninitializedLazyObject($ghost), $ghost->value, $copy->value, $number);
$watch = WeakReference::create($copy);
$map = new WeakMap;
$map[$copy] = [$copy];
$second = clone $map;
unset($ghost);
gc_collect_cycles();
try {
    $number = [];
} catch (TypeError $e) {
    echo "typed\n";
}
unset($copy);
gc_collect_cycles();
var_dump(count($map), count($second), $watch->get());
$number = [];
var_dump($number);

class ScopedCopy {
    public function duplicate(): static { return clone $this; }
    protected function __clone() { echo "protected\n"; }
}
$source = new ScopedCopy;
var_dump($source->duplicate() !== $source);
try {
    clone $source;
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}

class PrivateCopy {
    public function duplicate(): static { return clone $this; }
    private function __clone() { echo "private\n"; }
}
class DerivedCopy extends PrivateCopy {}
$source = new DerivedCopy;
var_dump($source->duplicate() !== $source);
try {
    clone $source;
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
