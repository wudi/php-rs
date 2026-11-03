<?php
// Two generators delegating to the same generator: once it returns, the
// delegating generator becomes the current element and keeps showing the
// delegate's last value (`zend_generator_update_current` copies it), while the
// `yield from` result receives the delegate's return value.
function gen($a = 0)
{
    yield 1 + $a;
    if ($a < 1) {
        echo "G0: before yf\n";
        var_dump(yield from gen($a + 1));
        echo "G0: after yf\n";
    }
    yield 3 + $a;
    echo "G0 end\n";
    return 5 + $a;
}

function bar($gen)
{
    echo "bar before yf\n";
    var_dump(yield from $gen);
    echo "bar after yf\n";
}

$gen = gen();
$gens[] = bar($gen);
$gens[] = bar($gen);
$i = 0;
do {
    $i++;
    echo "== iter $i\n";
    foreach ($gens as $n => $g) {
        echo "g$n current: ";
        var_dump($g->current());
        echo "g$n next\n";
        $g->next();
    }
} while ($gens[0]->valid());
echo "== final\n";
var_dump($gens[1]->valid());
