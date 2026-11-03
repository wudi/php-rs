<?php
// A GC collection triggered inside realize() must not keep the transient
// ReflectionProperty receiver alive as a root, or the object is still marked
// as lazy when the collect-then-reset destructor runs.
class C {
    public $a;
}

class D {
    public $self;
    public function __construct() {
        $this->self = $this;
    }
    public function __destruct() {
        global $obj, $reflector;
        $reflector->resetAsLazyGhost($obj, function () {});
    }
}

new D();

$reflector = new ReflectionClass(C::class);

for ($i = 0; $i < 10000; $i++) {
    $obj = $reflector->newLazyGhost(function ($obj) {});

    // Add to roots
    $obj2 = $obj;
    unset($obj2);

    // Initialize all props to mark object non-lazy. Also create a cycle.
    $reflector->getProperty('a')->setRawValueWithoutLazyInitialization($obj, $obj);
}

var_dump($obj);
