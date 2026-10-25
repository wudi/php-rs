<?php
// `final` alone promotes a constructor parameter (promotion_flags includes
// ZEND_ACC_FINAL), and the property reports IS_FINAL
class C {
    public function __construct(final $a, public $b, final public int $c = 1) {}
}
$rc = new ReflectionClass('C');
foreach ($rc->getProperties() as $p) {
    printf("%s final=%d mod=%d\n", $p->getName(), $p->isFinal(), $p->getModifiers());
}
$c = new C(1, 2);
$c->a = 5;
try {
    $c->a = 6;
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
