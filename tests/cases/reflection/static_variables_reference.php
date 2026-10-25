<?php
// getStaticVariables addrefs the storage: a `use (&$x)`-style reference into a
// static stays shared, so assigning through it is visible in the function
function foo() {
    $r = new ReflectionFunction(__FUNCTION__);
    $snapshot = $r->getStaticVariables()['a'];

    static $a = 42;
    var_dump($a);

    $staticVar = &$r->getStaticVariables()['a'];
    $staticVar = $snapshot;
}

foo();
foo();
