<?php
// A null caller argument has its own signature tag (code 5), so a function
// called with null no longer deoptimises just because of the argument.
function pass_null($x) { return $x; }
function null_is_null($x) { return $x === null; }
function null_to_int($x) { return (int)$x; }
function null_plus($x) { return $x + 3; }
function null_default($x, $y = null) { return $x === null ? $y : $x; }
function loop_null_arg($x, $n) { $s = 0; for ($i=0;$i<$n;$i++) { $s += (int)$x; } return $s; }
var_dump(pass_null(null), null_is_null(null), null_to_int(null), null_plus(null));
var_dump(null_default(null), null_default(null, 5));
var_dump(loop_null_arg(null, 100));
// enough calls that a deoptimising body would be measurably slower
for ($i=0;$i<30000;$i++) { pass_null(null); }
var_dump(pass_null(null));
