<?php
// iters: 300000
function widthZero() { $n = 1; return $n; }
function widthOne($a) { return $a; }
function widthTwo($a, $b) { return $b; }
function widthThree($a, $b, $c) { return $c; }
function widthFour($a, $b, $c, $d) { return $d; }
function widthEight($a, $b, $c, $d, $e, $f, $g, $h) { return $h; }
function widthTyped(int $a, int $b) { return $b; }
function measureWidth($mode, $n) {
    $a = 13;
    $b = 27;
    $s = str_repeat('p', 30);
    $v = [1, 2];
    $obj = new stdClass;
    $sum = 0;
    $start = hrtime(true);
    switch ($mode) {
        case 'zero':
            for ($i = 0; $i < $n; ++$i) $sum += widthZero();
            break;
        case 'one':
            for ($i = 0; $i < $n; ++$i) $sum += widthOne($i);
            break;
        case 'two':
            for ($i = 0; $i < $n; ++$i) $sum += widthTwo($a, $i);
            break;
        case 'three':
            for ($i = 0; $i < $n; ++$i) $sum += widthThree($a, $b, $i);
            break;
        case 'four':
            for ($i = 0; $i < $n; ++$i) $sum += widthFour($a, $b, $a, $i);
            break;
        case 'eight':
            for ($i = 0; $i < $n; ++$i) $sum += widthEight($a, $b, $a, $b, $a, $b, $a, $i);
            break;
        case 'owners':
            for ($i = 0; $i < $n; ++$i) $sum += widthFour($s, $v, $obj, $i);
            break;
        case 'typed':
            for ($i = 0; $i < $n; ++$i) $sum += widthTyped($a, $i);
            break;
        default:
            throw new InvalidArgumentException($mode);
    }
    $elapsed = hrtime(true) - $start;
    if ($sum !== ($mode === 'zero' ? $n : intdiv($n * ($n - 1), 2))) {
        throw new LogicException("Unexpected sum $sum");
    }
    return $elapsed / $n;
}
$mode = $argv[1] ?? 'two';
measureWidth($mode, 500);
echo measureWidth($mode, 300000), "\n";
