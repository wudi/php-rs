<?php
class LoopMarker {}
function countEdges($limit, $marker) {
    $a = $b = $c = $d = $e = $f = $g = 0;
    do { ++$a; } while ($a < $limit);
    do { ++$b; } while ($b <= $limit);
    do { ++$c; } while ($c !== $limit);
    do { ++$d; } while ($d != $limit);
    do { $v = ++$e < $limit ? $e : null; } while (isset($v));
    do { $v = ++$f < $limit ? $f : null; } while (is_int($v));
    do { $v = ++$g < $limit ? $marker : null; } while ($v instanceof LoopMarker);
    return [$a, $b, $c, $d, $e, $f, $g];
}
$marker = new LoopMarker;
for ($i = 0; $i < 40; ++$i) {
    countEdges(3, $marker);
}
foreach ([1, 1023, 1024, 1025, 4097] as $limit) {
    echo implode(',', countEdges($limit, $marker)), "\n";
}
