<?php
// php_splice holds its own reference while it works: a destructor that runs on
// a removed element and writes to the caller's array copies it, orphaning the
// table being spliced (array.c:3550, GH-16649). One that leaves the variable
// alone is fine.
class Appends { public function __destruct() { global $a; $a[] = 'from dtor'; } }
$a = ['x', new Appends, 'y'];
try {
    array_splice($a, 1, 1);
    echo "no error\n";
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}

class Quiet { public function __destruct() { echo "quiet dtor\n"; } }
$b = ['x', new Quiet, 'y'];
$r = array_splice($b, 1, 1);
var_dump($b, count($r));

// a destructor that only reads the array keeps the splice intact
class Reads { public function __destruct() { global $c; echo "count ", count($c), "\n"; } }
$c = ['x', new Reads, 'y'];
try {
    array_splice($c, 1, 1);
    echo "kept\n";
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
var_dump($c);
