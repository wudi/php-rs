<?php
// `$s = (string)$v` has the shape of a concat pair: the cast fills a temporary
// and the assignment moves it into the slot, so the string the slot already
// holds takes the new text instead of a fresh allocation. The runtime rewrites
// only a string nothing else holds; a loop that also allocates elsewhere drops
// the reuse and keeps its rewind.

// the destination string is rewritten every iteration; the last one wins
$s = "";
for ($i = 0; $i < 6; $i++) {
    $s = (string)$i;
}
echo $s, "\n";

// an alias taken before the loop shares the bytes: the cast allocates instead
$base = "keep";
$alias = $base;
for ($i = 0; $i < 3; $i++) {
    $base = (string)$i;
}
echo $alias, "|", $base, "\n";

// bool and null render without digits
$b = "";
for ($i = 0; $i < 4; $i++) {
    $b = (string)($i % 2 == 0);
}
echo $b, "\n";
$n = "";
for ($i = 0; $i < 3; $i++) {
    $n = (string)null;
}
echo "[", $n, "]\n";

// the value escapes into an array every iteration
$esc = "";
$all = [];
for ($i = 0; $i < 4; $i++) {
    $esc = (string)$i;
    $all[] = $esc;
}
echo $esc, "|", count($all), "\n";

// a loop that allocates elsewhere keeps freeing its own storage
$w = "";
$sum = 0;
for ($i = 1; $i < 200; $i++) {
    $w = (string)$i;
    $sum += strlen($w);
}
echo $w, " ", $sum, "\n";

// the reused string outlives the loop; a later append still copies it
$after = "";
for ($i = 0; $i < 3; $i++) {
    $after = (string)($i * 100);
}
$copy = $after;
$after .= "!";
echo $copy, "|", $after, "\n";

// the destination is a parameter: the caller's string stays untouched
function conv($p) {
    $p = (string)7;
    return $p;
}
$orig = "v";
echo conv($orig), "|", $orig, "\n";

// a float operand is not the reuse: its text needs the general conversion
$f = "";
for ($i = 0; $i < 3; $i++) {
    $f = (string)($i + 0.5);
}
echo $f, "\n";
