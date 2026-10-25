<?php
// ReflectionReference::fromArrayElement returns an object only for a real
// reference element (rc=1 non-self-array refs are ignorable), throws for a
// missing key, and getId() is stable for the same reference.
$ary = [0, 1, 2, 3];
$ref2 =& $ary[2];
$ref3 =& $ary[3];
var_dump(ReflectionReference::fromArrayElement($ary, 0));
var_dump(ReflectionReference::fromArrayElement($ary, 1));
$r2 = ReflectionReference::fromArrayElement($ary, 2);
var_dump($r2 instanceof ReflectionReference);
$r3 = ReflectionReference::fromArrayElement($ary, 3);
var_dump($r2->getId() === $r2->getId());
var_dump($r2->getId() !== $r3->getId());
$ary2 = [&$ary[2], &$ref3];
var_dump($r2->getId() === ReflectionReference::fromArrayElement($ary2, 0)->getId());
var_dump($r3->getId() === ReflectionReference::fromArrayElement($ary2, 1)->getId());
try {
    ReflectionReference::fromArrayElement($ary, 9);
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}
try {
    ReflectionReference::fromArrayElement([], []);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
$a = [&$a];
var_dump(ReflectionReference::fromArrayElement($a, 0) instanceof ReflectionReference);
