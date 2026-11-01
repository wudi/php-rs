<?php
// Per-fetch-mode array offset diagnostics: null and float offsets, invalid
// offset types, and the wording each fetch mode uses.

$c = ['' => 5, 5 => 'x', 'a' => 1];
$n = null;
$f = 5.5;

echo "-- null offset --\n";
var_dump($c[$n]);
$c[$n] = 1;
$c[$n] += 1;
var_dump(isset($c[$n]));
var_dump(empty($c[$n]));
var_dump($c[$n] ?? 'dflt');
$r = &$c[$n];
unset($c[$n]);

echo "-- float offset --\n";
var_dump($c[$f]);
$c[$f] = 2;
$c[$f] += 1;
var_dump(isset($c[$f]));
var_dump($c[$f] ?? 'dflt');
$r = &$c[$f];
unset($c[$f]);

echo "-- unset of a nested null offset --\n";
$a = ['' => ['' => 1]];
unset($a[$n][$n]);
var_dump($a);

echo "-- invalid offset types --\n";
$bad = [];
$obj = new stdClass;
foreach (['read', 'isset', 'coalesce'] as $how) {
    try {
        match ($how) {
            'read' => $c[$bad],
            'isset' => isset($c[$bad]),
            'coalesce' => $c[$bad] ?? 1,
        };
    } catch (Error $e) {
        echo $how, ': ', $e->getMessage(), "\n";
    }
}
try {
    unset($c[$bad]);
} catch (Error $e) {
    echo 'unset: ', $e->getMessage(), "\n";
}
try {
    isset($obj[$n]);
} catch (Error $e) {
    echo 'object: ', $e->getMessage(), "\n";
}

echo "-- unset through an ArrayAccess result --\n";
class Coll implements ArrayAccess {
    public function offsetExists(mixed $o): bool { return true; }
    public function offsetGet(mixed $o): mixed { return 1; }
    public function offsetSet(mixed $o, mixed $v): void { echo "set\n"; }
    public function offsetUnset(mixed $o): void { echo "unset $o\n"; }
}
$coll = new Coll;
try {
    unset($coll[$n][$n]);
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}

echo "-- ArrayObject IS fetch converts the key once --\n";
$ao = new ArrayObject(['' => ['x' => 1]]);
var_dump(isset($ao[$n]));
var_dump(isset($ao[$n][$n]));
