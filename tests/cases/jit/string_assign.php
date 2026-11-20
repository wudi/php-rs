<?php
// A literal assigned to a slot nothing grows keeps its pointer into the op
// array; a slot a `.=` may grow takes its own copy first, so growth never
// touches the literal - or another slot that shares it.

// growth starts from a literal: the first append copies, the rest grow
$s = "";
for ($i = 0; $i < 5; $i++) {
    $s .= "ab";
}
echo $s, "\n";

// two slots share the literal; growing one leaves the other alone
$a = "lit";
$b = $a;
$b .= "!";
echo $a, "|", $b, "\n";

// an expression result shares the assignment's value, then one grows
$x = ($y = "pq");
$y .= "r";
echo $x, "|", $y, "\n";

// a fresh concatenation is grown in place
$t = "a" . "b";
for ($i = 0; $i < 3; $i++) {
    $t .= $i;
}
echo $t, "\n";

// a literal that is never appended is just read
$u = "plain";
echo $u, "\n";

// a parameter is never grown in place: the caller's string stays
function add($p) {
    $p .= "!";
    return $p;
}
$v = "call";
echo add($v), "|", $v, "\n";

// a literal element of an array is not the grown slot
$arr = ["k" => "elem"];
$w = $arr["k"];
$w .= "?";
echo $arr["k"], "|", $w, "\n";
