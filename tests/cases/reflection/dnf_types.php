<?php
// DNF types: `getTypes()` keeps each `(A&B)` part of a union whole, while an
// intersection type lists plain named types.
interface A {}
interface B {}
interface C {}
function pure(A&B $x): void {}
function dnf(D&C $x): void {}
function nullableDnf((A&B)|null $x): void {}
function mixedDnf((A&B)|C $x): void {}
foreach (['pure', 'dnf', 'nullableDnf', 'mixedDnf'] as $f) {
    $t = (new ReflectionFunction($f))->getParameters()[0]->getType();
    echo $f, ": ", get_class($t), " ", $t, "\n";
    foreach ($t->getTypes() as $p) {
        echo "  ", get_class($p), " ", $p, "\n";
        if ($p instanceof ReflectionUnionType || $p instanceof ReflectionIntersectionType) {
            foreach ($p->getTypes() as $q) {
                echo "    ", get_class($q), " ", $q, "\n";
            }
        }
    }
}
