<?php
// A ghost's first dynamic write during the initializer duplicates the
// property table Zend had addref'd; table views keep that snapshot while the
// declared slots keep changing.
#[AllowDynamicProperties]
class C {
    public int $b = 1;
    public function __construct() {
        $this->a = 1;
        $this->b = 3;
    }
}

$r = new ReflectionClass(C::class);
$obj = $r->newLazyGhost(function ($obj) {
    $obj->__construct();
});
var_dump($obj);
$obj->a += 1;
var_dump($obj);
echo count((array) $obj), "\n";
foreach ($obj as $k => $v) {
    echo $k, "=", var_export($v, true), "\n";
}
