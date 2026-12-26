<?php
// The same call site can resolve methods with different reference parameters.
class WriteEnds {
    public function update(&$a, $b, $c, $d, $e, $f, $g, &$h) {
        $a += $b;
        $h += $g;
        return [$a, $b, $g, $h];
    }
}
class WriteInner {
    public function update($a, &$b, $c, $d, $e, $f, &$g, $h) {
        $b += $a;
        $g += $h;
        return [$a, $b, $g, $h];
    }
}
function invokeUpdate($writer, $shared) {
    $a = 1; $b = 2; $g = 7; $h = 8;
    if ($shared) {
        $b =& $a;
        $h =& $g;
    }
    $result = $writer->update($a, $b, 3, 4, 5, 6, $g, $h);
    return [$result, $a, $b, $g, $h];
}
function optionalTail($a, $b, $c, $d, $e, $f, $g, &$h = null, &$i = null) {
    $h = $a + $g;
    $i = $b + $f;
    return $h + $i;
}
function tailCases() {
    $short = optionalTail(1, 2, 3, 4, 5, 6, 7);
    $eight = optionalTail(1, 2, 3, 4, 5, 6, 7, $first);
    $nine = optionalTail(1, 2, 3, 4, 5, 6, 7, $second, $third);
    return [$short, $eight, $nine, $first, $second, $third];
}
$writers = [new WriteEnds, new WriteInner];
for ($i = 0; $i < 240; ++$i) {
    $cases[$i % 4] = invokeUpdate($writers[$i % 2], ($i & 2) !== 0);
    $tail = tailCases();
}
var_dump($cases, $tail);
