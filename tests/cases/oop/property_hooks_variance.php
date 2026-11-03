<?php
// A set hook's value parameter may be a supertype of the property type, and
// the check waits for classes declared later: the unresolved names keep the
// class out of early binding (num_hooked_prop_variance_checks).
interface X {}
interface Y extends X {}

class Test {
    public Y $prop {
        set(X $prop) { echo "set\n"; }
    }
}

$t = new Test;
$t->prop = new Y;
var_dump($t->prop instanceof Y);
