<?php
function appendAliases($key) {
    $outer = [$key => []];
    $x =& $outer[$key];
    $y =& $x;
    for ($i = 0; $i < 75; ++$i) {
        if ($i === 5) $snapshot = $x;
        if ($i === 7) $saved = $outer;
        if ($i === 12) gc_collect_cycles();
        $outer[$key][] = $i;
        $outer[$key][] = 's' . $i;
        if ($x !== $outer[$key] || $y !== $x) throw new Exception('lost alias');
    }
    echo json_encode([$snapshot, count($saved[$key]), count($x), end($y)]), "\n";
    unset($saved);
    foreach ($x as $i => &$v) {
        if ($i === 1) $outer[$key][] = 'added';
        if ($i > 146) echo $i, '=', $v, "\n";
    }
    unset($v);
    foreach ($x as $i => $v) {
        if (!$i) $outer[$key][] = null;
        if ($i > 149) echo $i, '=', $v, "\n";
    }
    echo count($x), "\n";
    $x = [1, 2, 3];
    $outer[$key][] = $x;
    $outer[$key][] = $outer[$key];
    echo json_encode($y), "\n";
    $x = [PHP_INT_MAX => 1];
    try { $outer[$key][] = 1; } catch (Error $e) { echo $e->getMessage(), "\n"; }
    $x = 'abc';
    try { $outer[$key][] = 1; } catch (Error $e) { echo $e->getMessage(), "\n"; }
}
foreach ([0, '02', 'name', -1] as $key) appendAliases($key);

class TypedList { public array $items = []; }
$obj = new TypedList();
$a = [];
$a[0] =& $obj->items;
$alias =& $a[0];
for ($i = 0; $i < 70; ++$i) $a[0][] = $i;
try { $alias = 'wrong'; } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
echo count($obj->items), ' ', end($alias), "\n";
unset($obj->items);
$alias = [];
$a[0][] = 4;
$a[0][] = 5;
set_error_handler(function ($n, $s) use (&$alias) {
    echo $s, "\n";
    $alias = ['new'];
    return true;
});
$a[0][] = $undefined;
restore_error_handler();
echo json_encode($alias), "\n";
function aliasRoots() {
    $rows = [[]];
    $x =& $rows[0];
    for ($round = 0; $round < 3; ++$round) {
        gc_collect_cycles();
        $before = gc_status()['roots'];
        for ($i = 0; $i < 128; ++$i) $rows[0][] = $i;
        echo gc_status()['roots'] - $before, ' ', count($x), "\n";
    }
}
aliasRoots();
