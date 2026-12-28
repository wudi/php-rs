<?php
function walk_dense(ArrayIterator $it, callable $reenter): array {
    $rows = [];
    foreach ($it as $key => $value) {
        $rows[] = [$key, $value, $it->key(), $it->offsetGet($key)];
        if (count($rows) === 1) $reenter($it);
    }
    return [$rows, $it->key(), $it->current()];
}

$source = ['a' => 1, 'b' => 2, 'c' => 3, 'd' => 4];
foreach ([
    static function ($it) {
        foreach ($it as $key => $v) {
            if ($key === 'b') break;
        }
    },
    static function ($it) {
        unset($it['a'], $it['c']);
        $it['e'] = 5;
    },
    static function ($it) {
        $ref = 22;
        $it['b'] =& $ref;
        $ref++;
        $it['d'] = $it['b'] + 1;
    },
    static function ($it) {
        $snapshot = $it->__serialize()[1];
        $it['b'] = 20;
        echo json_encode($snapshot), "\n";
    },
] as $action) {
    $direct = new ArrayIterator($source);
    $owner = new ArrayObject($source);
    echo json_encode(walk_dense($direct, $action)), "\n";
    echo json_encode(walk_dense($owner->getIterator(), $action)), "\n";
    echo json_encode([$source, $direct->getArrayCopy(), $owner->getArrayCopy()]), "\n";
}

$values = [10, 20, 30];
$it = new ArrayIterator($values);
$values[1] = 90;
foreach ($it as &$v) $v++;
unset($v);
var_dump($values, $it->getArrayCopy());
