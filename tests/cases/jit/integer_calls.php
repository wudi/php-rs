<?php
// The JIT compiles the pure integer recursive shapes below; the fallbacks
// (wrong argument type, missing/extra arguments, overflow, `return null`)
// must produce the interpreter's output byte for byte.

function fact($n) { return $n <= 1 ? 1 : $n * fact($n - 1); }
function sumto($n) { return $n == 0 ? 0 : $n + sumto($n - 1); }
function nullret($n) { if ($n > 0) { return 1; } return null; }
function addone($n) { return $n + 1; }

var_dump(fact(0));
var_dump(fact(10));
var_dump(fact(20));
var_dump(fact(21));        // overflow: the interpreter's float result
var_dump(sumto(100));

var_dump(nullret(3));
var_dump(nullret(0));

var_dump(addone(41));
var_dump(addone("41"));    // string argument: not compiled
var_dump(addone(1.5));     // float argument: not compiled
var_dump(fact("5"));

try { addone(); } catch (ArgumentCountError $e) { echo $e->getMessage(), "\n"; }
var_dump(addone(1, 2));    // extra argument

$f = 'fact';
var_dump($f(6));
var_dump(fact(...)(7));
