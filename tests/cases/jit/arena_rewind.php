<?php
// A loop that discards a string every iteration reclaims its arena storage at
// the back edge, so it stays native past the 8 MB call budget. Everything
// that has to outlive an iteration - a value in a slot the loop still uses, an
// echoed line - still does, and the interpreter replay of a deopt sees the
// same values. The whole file stays eligible for the native tier.

// the discarded operand per iteration never accumulates
$last = "";
for ($i = 0; $i < 5000; $i++) {
    $last = "x" . $i;
}
echo $last, "\n";

// a value written before the loop survives every rewind
$keep = "keep";
$n = 0;
$i = 0;
while ($i < 3000) {
    $tmp = $keep . "-" . $i;
    $n += strlen($tmp);
    $i++;
}
echo $keep, " ", $n, "\n";

// an alias taken inside the loop keeps its bytes past the back edge
$s = "start";
$t = "none";
for ($i = 0; $i < 3; $i++) {
    $t = $s;
    $s = $s . $i;
}
echo $t, "|", $s, "\n";

// an element read in one iteration is the value stored in that iteration,
// not one freed by a later rewind
$src = ["a" => "one", "b" => "two"];
for ($i = 0; $i < 6000; $i++) {
    $e = $src[$i % 2 == 0 ? "a" : "b"];
    $e = $e . "!";
}
echo $e, "\n";

// nested loops: the inner head rewinds, the outer one sees the inner's result
$acc = "";
for ($i = 0; $i < 50; $i++) {
    for ($j = 0; $j < 40; $j++) {
        $inner = "i" . $i . "j" . $j;
    }
    $acc .= $inner;
}
echo strlen($acc), " ", $inner, "\n";

// echo output is a side effect, not arena contents: every line survives
for ($i = 0; $i < 3; $i++) {
    echo "line", $i, "\n";
}

// a loop whose body allocates nothing is untouched and still correct
$sum = 0;
for ($i = 0; $i < 100000; $i++) {
    $sum += $i;
}
echo $sum, "\n";

echo "done\n";
