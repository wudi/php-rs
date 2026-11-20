<?php
// `$s .= $x` grows the string in place when the slot is the only holder: the
// JIT's ownership dataflow proves no other slot or argument buffer received
// the word, and the helper still requires Zend's `Z_REFCOUNT == 1`, so bytes
// an interpreter value holds separate into a copy instead of changing under
// it.

$s = "";
for ($i = 0; $i < 2000; $i++) {
    $s .= "ab";
}
echo strlen($s), " ", substr($s, 0, 6), "\n";

// an alias taken before the append keeps the old bytes
$s = "hello";
$t = $s;
$s .= " world";
echo $t, "|", $s, "\n";

// what the slot held before is dead, and the literal it started from is not
// touched: appending to the grown string leaves later literals intact
$s = "lit";
for ($i = 0; $i < 3; $i++) {
    $s .= "-x";
}
echo $s, " ", "lit", "\n";

// an array element keeps its bytes
$s = "x";
$a = [];
$a[] = $s;
$s .= "yz";
echo $a[0], "|", $s, "\n";

// a parameter is the caller's own copy of the value, so a callee's append
// stays local
function grow($v)
{
    $v .= "!";
    return $v;
}
$p = "arg";
echo grow($p), "|", $p, "\n";

// a rope's first operand survives an append to the same slot
$s = "left";
$t = $s . "right";
$s .= "!";
echo $t, "|", $s, "\n";

// a cast may share the string until it is grown
$s = "n";
$c = (string) $s;
$s .= "1";
echo $c, "|", $s, "\n";

// self-append doubles rather than reading the bytes it is writing
$s = "ab";
$s .= $s;
$s .= $s;
echo $s, "\n";

// a shared literal stays a literal for every other use
$lit = "const";
$s = "";
for ($i = 0; $i < 100; $i++) {
    $s .= $lit;
}
echo $s === str_repeat("const", 100) ? "ok" : "bad", " ", $lit, "\n";

// a dimension read hands the slot its own copy
$arr = ["k" => "base"];
$e = $arr["k"];
$e .= "-more";
echo $e, "|", $arr["k"], "\n";

// the expression value of `.=` shares the grown string
$s = "z";
$u = $s .= "!";
echo $s, "|", $u, "\n";

// a loop that takes an alias on one path loses ownership at the join
$s = "a";
$t = "";
for ($i = 0; $i < 4; $i++) {
    if ($i == 2) {
        $t = $s;
    }
    $s .= "z";
}
echo $t, "|", $s, "\n";

// every iteration's snapshot is the value from before that append
$s = "a";
for ($i = 0; $i < 4; $i++) {
    $t = $s;
    $s .= $i;
    echo $t, ";";
}
echo $s, "\n";

// a returned string belongs to the call that built it
function build($n)
{
    $s = "";
    for ($i = 0; $i < $n; $i++) {
        $s .= "ab";
    }
    return $s;
}
$a = build(3);
$b = build(4);
$a .= "!";
echo $a, "|", $b, "\n";

echo "done\n";
