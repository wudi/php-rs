<?php
// A mutable input is duplicated before the first fetch. Both tables own
// each object bucket, even before the caller writes to the original.
gc_collect_cycles();
$row = (object)['value' => 1];
$data = ['a' => $row, 'b' => $row];
$it = new ArrayIterator($data);
debug_zval_dump($row);
unset($data['a']);
foreach ($it as $k => $v) echo "$k=$v->value\n";
unset($it, $v, $data);
debug_zval_dump($row);
var_dump(gc_collect_cycles());

function visitBuckets(ArrayIterator $it): array {
    $visited = [];
    foreach ($it as $key => $value) {
        $visited[] = [$key, $value, $it->key()];
        if ($value === 'a') {
            unset($it[$key]);
            $it[] = 'added';
        } elseif ($value === 'c') {
            $it->next();
        }
    }
    $visited[] = [$it->valid(), $it->key()];
    $it[] = 'after';
    $visited[] = [$it->key(), $it->current()];
    return $visited;
}
$ref = 'c';
foreach ([['a', 'b', &$ref, 'd'], ['x' => 'a', -1 => 'b', 'z' => &$ref, 7 => 'd']] as $rows) {
    $direct = new ArrayIterator($rows);
    $owner = new ArrayObject($rows);
    echo json_encode(visitBuckets($direct)), "\n";
    echo json_encode(visitBuckets($owner->getIterator())), "\n";
    $ref = 'changed';
    foreach ($direct as $value) echo $value, "\n";
    echo json_encode($rows), "\n";
    $ref = 'c';
}
// A dense hash can shrink and grow between two fetches.
$it = new ArrayIterator(['a' => 1, 'b' => 2, 'c' => 3]);
foreach ($it as $key => $value) {
    echo $key, $value, "\n";
    if ($key === 'a') {
        unset($it['c'], $it['b']);
        $it['new'] = 4;
    }
}
var_dump($it->valid(), $it->key());
