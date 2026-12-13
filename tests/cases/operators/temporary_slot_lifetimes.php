<?php
// Keep a scalar live while a second concatenation reuses the first one's slot.
// Repeat the expression to exercise slot allocation beyond small inline bodies.
function combine($s) {
    $a = $s . $s;
    $b = strlen($a) . ($s . $s);
    $c = strlen($b) . ($a . $s);
    $d = strlen($c) . ($b . $s);
    $e = strlen($d) . ($c . $s);
    $f = strlen($e) . ($d . $s);
    $g = strlen($f) . ($e . $s);
    $h = strlen($g) . ($f . $s);
    $i = strlen($h) . ($g . $s);
    $j = strlen($i) . ($h . $s);
    $k = strlen($j) . ($i . $s);
    $l = strlen($k) . ($j . $s);
    $m = strlen($l) . ($k . $s);
    $n = strlen($m) . ($l . $s);
    $o = strlen($n) . ($m . $s);
    $p = strlen($o) . ($n . $s);
    $q = strlen($p) . ($o . $s);
    return [$b, $c, $p, $q];
}
for ($i = 0; $i < 256; ++$i) {
    $result = combine('x');
    if ($i === 0 || $i === 255) var_dump($result);
}
