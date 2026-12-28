<?php
declare(strict_types=1);

function appendCopy(array $source, $value): array {
    $copy = $source;
    $copy[] = strtoupper($value);
    return [$source, $copy];
}

function writeRow($key, $value): array {
    $row = [$key => $value];
    $snapshot = $row;
    $row[$key] = [$value];
    $row[$key] = $value + 1;
    $row[] = $value + 2;
    $row[] = $value;
    $row[0] = $key;
    return [$snapshot, $row, [$key => $value, $key => $value + 3, $value]];
}

function overwrite(&$row, $key, $value): void {
    $row[$key] = $value;
    $row[] = $value;
}

$packed = range(0, 6);
$mixed = ['a' => 1, 'b' => 2, 7 => 3];
unset($mixed[7]);
$keys = [0, '0', '01', -4, '-3', 'name', 8, "a\0b"];
for ($i = 0; $i < 200; ++$i) {
    $key = $keys[$i % count($keys)];
    $rows[$key] = writeRow($key, $i);
    $a = appendCopy($packed, 'packed');
    $b = appendCopy($mixed, 'mixed');
    $row = [$i];
    overwrite($row, 0, $i + 1);
}
var_dump($rows, $a, $b, $row);

// A separated table keeps live references and the original next free key.
$n = 10;
$refs = ['x' => &$n, -5 => 1];
$alias =& $refs;
$saved = $refs;
overwrite($alias, 'x', 23);
var_dump($n, $refs, $saved, appendCopy($refs, 'last'));
$empty = [10 => 'gone'];
unset($empty[10]);
var_dump(appendCopy($empty, 'empty'));

class RetiredBucket {
    function __destruct() { throw new RuntimeException('retired'); }
}
$row = [new RetiredBucket];
try {
    overwrite($row, 0, 'installed');
} catch (RuntimeException $e) {
    var_dump($e->getMessage(), $row);
}
foreach ([[PHP_INT_MAX => 1], [PHP_INT_MAX - 1 => 2]] as $full) {
    try {
        var_dump(appendCopy($full, 'limit'));
    } catch (Error $e) {
        var_dump($e->getMessage(), $full);
    }
}
try {
    overwrite($row, [], 9);
} catch (TypeError $e) {
    var_dump($e::class, $row);
}
