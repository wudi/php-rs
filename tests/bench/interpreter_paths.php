<?php
// iters: 500000
// Measure one interpreter path per invocation.
class PathInput {
    public int $value = 7;
}
function readInput($value) { return $value; }

$mode = $argv[1] ?? 'branch';
$n = 500000;
$input = new PathInput;
$sum = 0;
$start = hrtime(true);
if ($mode === 'branch') {
    for ($i = 0; $i < $n; ++$i) {
        if ((($i & 1) && ($i & 2)) || ($i & 4)) ++$sum;
    }
    $expected = 312500;
} elseif ($mode === 'send') {
    for ($i = 0; $i < $n; ++$i) {
        $sum += readInput($input->value);
    }
    $expected = $n * 7;
} elseif ($mode === 'identity') {
    $a = [1, 2, 3];
    $b = $a;
    $float = 1.0;
    $integer = 1;
    for ($i = 0; $i < $n; ++$i) {
        if ($a === $b) ++$sum;
        if ($float !== $integer) ++$sum;
    }
    $expected = $n * 2;
} else {
    throw new InvalidArgumentException($mode);
}
$elapsed = hrtime(true) - $start;
if ($sum !== $expected) throw new LogicException("Unexpected result $sum");
echo $elapsed / $n, "\n";
