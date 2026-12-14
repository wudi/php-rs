<?php
// iters: 300000
class MethodInputs {
    public static function add($a, $b) { return $a + $b; }
    public static function eight($a, $b, $c, $d, $e, $f, $g, $h, $i = 0) {
        return $a + $b + $c + $d + $e + $f + $g + $h + $i;
    }
    public function combine($a, $b) { return $a + $b; }
}
class ChildInputs extends MethodInputs {}
function getReceiver($v) { return $v; }
function measureMethods($mode, $n) {
    $row = new MethodInputs;
    $child = new ChildInputs;
    $total = 0;
    $start = hrtime(true);
    if ($mode === 'static') {
        for ($i = 0; $i < $n; ++$i) $total += MethodInputs::add($i, 1);
    } elseif ($mode === 'inherited') {
        for ($i = 0; $i < $n; ++$i) $total += ChildInputs::add($i, 1);
    } elseif ($mode === 'eight') {
        for ($i = 0; $i < $n; ++$i) $total += MethodInputs::eight($i, 1, 0, 0, 0, 0, 0, 0);
    } elseif ($mode === 'nine') {
        for ($i = 0; $i < $n; ++$i) $total += MethodInputs::eight($i, 1, 0, 0, 0, 0, 0, 0, 0);
    } elseif ($mode === 'instance') {
        for ($i = 0; $i < $n; ++$i) $total += $row->combine($i, 1);
    } elseif ($mode === 'child') {
        for ($i = 0; $i < $n; ++$i) $total += $child->combine($i, 1);
    } elseif ($mode === 'temporary') {
        for ($i = 0; $i < $n; ++$i) $total += getReceiver($row)->combine($i, 1);
    } elseif ($mode === 'expression') {
        for ($i = 0; $i < $n; ++$i) $total += $row->combine($i + 1, 0);
    } elseif ($mode === 'static-expression') {
        for ($i = 0; $i < $n; ++$i) $total += MethodInputs::add($i + 1, 0);
    } else {
        throw new InvalidArgumentException($mode);
    }
    $elapsed = hrtime(true) - $start;
    if ($total !== intdiv($n * ($n + 1), 2)) throw new LogicException("Unexpected sum $total");
    return $elapsed / $n;
}
$mode = $argv[1] ?? 'static';
measureMethods($mode, 400);
echo measureMethods($mode, 300000), "\n";
