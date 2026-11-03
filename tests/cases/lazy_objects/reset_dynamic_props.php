<?php
// resetAsLazy* destroys the dynamic properties first; the destructor order
// and the handles the next allocations reuse follow from that.
class Canary {
    public function __destruct() {
        echo "Canary dtor id=", spl_object_id($this), "\n";
    }
}

#[AllowDynamicProperties]
class C {
    public $b;
    public function __construct() {
        $this->a = new Canary();
        echo "C ctor id=", spl_object_id($this), " canary=", spl_object_id($this->a), "\n";
    }
}

$reflector = new ReflectionClass(C::class);
$obj = new C();
echo "before reset id=", spl_object_id($obj), "\n";
$reflector->resetAsLazyGhost($obj, function ($obj) {
    $obj->__construct();
});
echo "after reset id=", spl_object_id($obj), "\n";
var_dump($obj->a);

$obj = new C();
$reflector->resetAsLazyProxy($obj, function ($obj) {
    return new C();
});
var_dump($obj->a);
