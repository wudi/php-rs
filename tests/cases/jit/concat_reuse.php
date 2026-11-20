<?php
// `$s = a . b` compiles to a concat into a dead temporary and an assignment, so
// the string `$s` already owns takes the result instead of a fresh allocation.
// The runtime rewrites it only when nothing else holds the bytes; a loop that
// also allocates elsewhere keeps its rewind and drops the reuse instead.

// the destination string is rewritten every iteration and the last one wins
$s = "";
for ($i = 0; $i < 6; $i++) {
    $s = "x" . $i;
}
echo $s, "\n";

// an alias taken before the loop shares the bytes: the runtime allocates
// rather than rewrite under the alias
$base = "keep";
$alias = $base;
for ($i = 0; $i < 3; $i++) {
    $base = $i . "-" . $base;
}
echo $alias, "|", $base, "\n";

// the value escapes into an array every iteration
$esc = "";
$all = [];
for ($i = 0; $i < 4; $i++) {
    $esc = "v" . $i;
    $all[] = $esc;
}
echo $esc, "|", count($all), "\n";

// a loop that allocates elsewhere keeps freeing its own storage
$n = 0;
$last = "";
for ($i = 0; $i < 200000; $i++) {
    $last = "x" . $i;
    $str = (string)$i;
    $n += strlen($str);
}
echo $last, " ", $n, "\n";

// concatenating a slot with itself is not a reuse: the operand is read
$self = "ab";
for ($i = 0; $i < 3; $i++) {
    $self = $self . $i;
}
echo $self, "\n";

// operands of every scalar type, and a float/int mix
$k = 3;
$m = "";
$m = $k . "|" . 2.5;
echo $m, "\n";
$m = true . "|" . $k;
echo $m, "\n";
$m = null . "|" . false;
echo $m, "\n";
$m = "abc" . "";
echo $m, "\n";

// the reused string outlives the loop; a later append still copies it
$after = "";
for ($i = 0; $i < 3; $i++) {
    $after = "n" . $i;
}
$copy = $after;
$after .= "!";
echo $copy, "|", $after, "\n";

// a nested loop: the inner slot is reused, the outer accumulates
$out = "";
for ($i = 0; $i < 3; $i++) {
    $row = "";
    for ($j = 0; $j < 3; $j++) {
        $row = $row . $j;
    }
    $out .= "[" . $row . "]";
}
echo $out, "\n";

// the destination is a parameter: the caller's string stays untouched
function tag($p) {
    $p = "<" . $p;
    return $p;
}
$orig = "v";
echo tag($orig), "|", $orig, "\n";
