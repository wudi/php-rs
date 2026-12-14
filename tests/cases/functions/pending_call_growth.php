<?php
function growthStep($name, $inner) {
    echo $name;
    return $inner + 1;
}
function growthInput($mode) {
    if ($mode === 'throw') throw new Exception('interrupted');
    if ($mode === 'pause') return Fiber::suspend('waiting');
    return $mode;
}
function nestedGrowth($mode, $fn) {
    return growthStep('a', $fn('b', growthStep('c', $fn('d',
        growthStep('e', $fn('f', growthStep('g', $fn('h',
            growthStep('i', growthInput($mode))
        ))))
    ))));
}
foreach ([0, 1, 'throw', 2] as $mode) {
    try {
        var_dump(nestedGrowth($mode, 'growthStep'));
    } catch (Exception $e) {
        echo $e->getMessage(), "\n";
    }
}
$fiber = new Fiber(fn() => nestedGrowth('pause', 'growthStep'));
var_dump($fiber->start());
var_dump(nestedGrowth(3, 'GROWTHSTEP'));
$fiber->resume(4);
var_dump($fiber->getReturn());
