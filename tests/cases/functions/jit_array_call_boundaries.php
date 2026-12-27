<?php
function combineRows($left, $right) {
    return $left + $right;
}

function pickColumn($row, $key) {
    return $row[$key] ?? 'missing';
}

class DiscardedColumn {
    public function __destruct() {
        echo "discarded\n";
        throw new Exception('stop');
    }
}

function mergeColumns($value) {
    return ['x' => 1] + ['x' => $value, 'y' => 2];
}

function mergeTemporary($throw) {
    return ['x' => 1] + ['x' => $throw ? new DiscardedColumn : null];
}

// An owning extra argument must survive a direct call and be visible to PHP.
function collectColumns($a, $b, $c, $d, $e, $f, $g) {
    return [debug_backtrace(0, 1)[0]['line'], func_get_args()];
}

function callCollector($n) {
    $line = __LINE__ + 1;
    $result = collectColumns($n, 2, 3, 4, 5, 6, 7, ['last' => $n]);
    return [$result[0] === $line, $result[1]];
}

for ($i = 0; $i < 150; ++$i) {
    $a = combineRows([2 => 'a', 'x' => false], ['x' => true, 1 => 'b']);
    $b = pickColumn(null, 'x');
    $c = mergeColumns($i);
    mergeTemporary(false);
    $d = callCollector($i);
}
var_dump($a, $b, $c, $d);
$n = 4;
$left = ['ref' => &$n];
$merged = combineRows($left, $left);
$merged['ref'] = 9;
var_dump($n, $left, combineRows(1.5, 2), pickColumn('abc', 1));
try {
    mergeTemporary(true);
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}
try {
    combineRows([], 1);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
