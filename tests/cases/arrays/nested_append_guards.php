<?php
function buildGroups($key) {
    $rows = [$key => []];
    $row = ['n' => 0];
    for ($i = 0; $i < 33; ++$i) {
        $row['n'] = $i;
        $rows[$key][] = $row;
        if ($i === 2) $outer = $rows;
        if ($i === 4) $inner = $rows[$key];
    }
    $rows[$key][] = ['temporary' => $i];
    $rows[$key][] = $rows[$key];
    $rows[$key][] = $rows;
    echo json_encode([$outer, $inner, $rows]), "\n";
}
foreach ([0, -1, '2', '02', 'tier'] as $key) buildGroups($key);

$group = [[1, 2, 3]];
$group[0][] = $group;
$group[0][] = $group[0];
$old = $group[0];
$alias =& $group[0];
$alias[] = 'a';
$group[0][] = 'b';
$source = 42;
$ref =& $source;
$group[0][] = $ref;
$source++;
echo json_encode([$old, $alias, $group]), "\n";
unset($alias);
$bucket = [['a', 'b']];
foreach ($bucket as $k => $snapshot) {
    $bucket[$k][] = 'c';
    echo json_encode([$snapshot, $bucket]), "\n";
}
$bucket = [['x' => 1, PHP_INT_MAX => 'last']];
try { $bucket[0][] = 'overflow'; } catch (Error $e) { echo $e->getMessage(), "\n"; }
$bucket = [[1, 2, 3]];
unset($bucket[0][1]);
$written = $bucket[0][] = 'result';
$bucket[0][] = null;
var_dump($written, $bucket);
set_error_handler(function ($level, $message) use (&$bucket) {
    echo $message, "\n";
    $bucket = [['replacement']];
    return true;
});
$bucket[0][] = $undefined;
restore_error_handler();
echo json_encode($bucket), "\n";

class AppendToken {
    function __construct(public int $i) {}
    function __destruct() { echo "drop ", $this->i, "\n"; }
}
function temporaryRow($n) { return [new AppendToken($n)]; }
$bucket = [[]];
for ($i = 0; $i < 10; ++$i) $bucket[0][] = temporaryRow($i);
echo "release\n";
unset($bucket);
