<?php
// unlike `parent::class`, a `parent::CONST` reference in a constant
// expression stays unresolved and raises a catchable Error at run time
class A {
    const B = parent::C;
}

try {
    A::B;
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
