<?php
// iters: 200000
interface Identified {}
interface HasValue extends Identified {}
class Blank {}
class ParentDefaults implements HasValue {
    public $value = 1;
}
class ChildDefaults extends ParentDefaults {}
class LeafDefaults extends ChildDefaults {}
class ScalarDefaults {
    public int $a = 1, $b = 2, $c = 3, $d = 4, $e = 5, $f = 6, $g = 7, $h = 8;
}
class SharedDefaults {
    public array $a = [1, 2, 3], $b = [4, 5, 6];
}
class NativeDefaults extends ArrayObject {}

function measureDefaults($mode, $n) {
    $sum = 0;
    $start = hrtime(true);
    if ($mode === 'empty') {
        for ($i = 0; $i < $n; ++$i) $sum += (new Blank) instanceof Blank;
    } elseif ($mode === 'inherited') {
        for ($i = 0; $i < $n; ++$i) $sum += (new LeafDefaults)->value;
    } elseif ($mode === 'scalar') {
        for ($i = 0; $i < $n; ++$i) $sum += (new ScalarDefaults)->h;
    } elseif ($mode === 'array') {
        for ($i = 0; $i < $n; ++$i) $sum += (new SharedDefaults)->a[0];
    } elseif ($mode === 'native') {
        for ($i = 0; $i < $n; ++$i) $sum += (new NativeDefaults) instanceof ArrayObject;
    } else {
        throw new InvalidArgumentException($mode);
    }
    $elapsed = hrtime(true) - $start;
    if ($sum !== ($mode === 'scalar' ? 8 : 1) * $n) throw new LogicException("Unexpected sum $sum");
    return $elapsed / $n;
}
$mode = $argv[1] ?? 'inherited';
measureDefaults($mode, 400);
echo measureDefaults($mode, 200000), "\n";
