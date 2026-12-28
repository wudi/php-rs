<?php
function observed($name, $value) {
    echo $name;
    return $value;
}

function chooseEdge($a, $b, $c) {
    if (!(observed('a', $a) && !observed('b', $b)) || observed('c', $c)) {
        echo " yes\n";
    } elseif (observed('d', $a) && (observed('e', $b) || !observed('f', $c))) {
        echo " next\n";
    } else {
        echo " no\n";
    }
    // The same tree in a value context must produce a boolean.
    return !($a && !$b) || $c;
}

foreach ([0, 1, '0', 'x', [], [0], null] as $a) {
    foreach ([false, true] as $b) {
        foreach ([false, true] as $c) var_dump(chooseEdge($a, $b, $c));
    }
}

function loopEdges($limit) {
    $sum = $checks = 0;
    for ($i = 0; ++$checks, !($i >= $limit) && ($i < 3 || $i % 4); ++$i) {
        if (!$i || $i === 2) continue;
        $sum += $i;
    }
    while (($i > 2 && --$i) || ($i === 2 && --$i)) $sum += $i;
    do {
        ++$i;
    } while (!($i >= 5 || ($i > 2 && $limit < 3)));
    return [$sum, $i, $checks];
}
for ($i = 0; $i < 200; ++$i) $out = loopEdges(10);
var_dump($out, loopEdges(0), loopEdges(2));
if (true || observed('never', false)) echo "constant\n";
if (false && observed('never', true)) echo "unreachable\n";

class EdgeOwner {
    public function __construct(private bool $fail) {}
    public function __destruct() {
        echo "drop\n";
        if ($this->fail) throw new RuntimeException("cleanup");
    }
}
function temporaryEdge($fail) {
    if (!(new EdgeOwner($fail)) || observed('right', true)) echo " taken\n";
}
foreach ([false, true, false] as $fail) {
    try {
        temporaryEdge($fail);
    } catch (RuntimeException $e) {
        echo "caught ", $e->getMessage(), "\n";
    } finally {
        echo "finally\n";
    }
}
