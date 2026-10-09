<?php
// first-class callable syntax f(...)
function add($a, $b) { return $a + $b; }
$f = add(...);
echo $f(2, 3), "\n";
class C { static function s($x) { return "s$x"; } function m($x) { return "m$x"; } }
echo C::s(...)(7), "\n";
$o = new C();
echo $o->m(...)(8), "\n";
echo strlen(...)("hello"), "\n";
// passing FCC around
$g = array_map(add(...), [1, 2, 3], [10, 20, 30]);
var_dump($g);
