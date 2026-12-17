<?php
function showBucket($it) {
    echo json_encode([$it->valid(), $it->key(), $it->current()]), "\n";
}
foreach ([range(10, 14), array_combine(range('a', 'e'), range(10, 14))] as $values) {
    foreach (array_keys($values) as $hole) {
        $a = $values;
        unset($a[$hole]);
        $it = new ArrayIterator($a);
        foreach ($it as $k => &$v) $v += 20;
        unset($v);
        echo json_encode($it->getArrayCopy()), "\n";
        $it->seek(2);
        unset($it[array_key_first($a)]);
        showBucket($it);
        $it->next();
        showBucket($it);
        try { $it->seek(-1); } catch (OutOfBoundsException $e) {}
        showBucket($it);
        try { $it->seek(20); } catch (OutOfBoundsException $e) {}
        showBucket($it);
        $it[] = 55;
        showBucket($it);
    }
}
$a = new ArrayObject(array_combine(range('a', 'h'), range(1, 8)));
$left = $a->getIterator();
$right = $a->getIterator();
$left->seek(3);
$right->seek(6);
unset($a['b'], $a['d']);
$a['i'] = 9;
showBucket($left);
showBucket($right);
$left->next();
showBucket($left);
$other = clone $left;
showBucket($other);
$a->ksort();
showBucket($right);
$a->exchangeArray(range(50, 57));
showBucket($left);
$right->__construct([7, 8]);
showBucket($right);

$it = new ArrayIterator([10, 20, 30, 40]);
foreach ($it as $k => $v) {
    echo "$k=$v\n";
    if ($k === 1) unset($it[0]);
}
$it->seek(2);
$it->next();
unset($it[3], $it[2]);
$it[] = 99;
$it[] = 88;
showBucket($it);
$it->next();
showBucket($it);

$tree = new RecursiveArrayIterator([[1], [2], [3]]);
unset($tree[1]);
$tree->seek(1);
var_dump($tree->key(), $tree->hasChildren(), $tree->getChildren()->current());

// PHP compacts a mixed array on copy. Packed arrays retain gaps until sorted.
foreach ([range(10, 17), array_combine(range('a', 'h'), range(10, 17))] as $values) {
    unset($values[array_key_first($values)]);
    $owner = new ArrayObject($values);
    $it = $owner->getIterator();
    $it->seek(2);
    $owner->ksort();
    showBucket($it);
    $owner = new ArrayObject($values);
    $it = $owner->getIterator();
    $it->seek(2);
    $owner->exchangeArray(range(30, 39));
    showBucket($it);
}

// Once rebound, an iterator must ignore changes to its former owner.
$owner = new ArrayObject(range(10, 17));
$it = $owner->getIterator();
$it->seek(3);
$it->__construct(range(30, 38));
$it->seek(5);
unset($owner[7], $owner[6], $owner[5], $owner[4], $owner[3]);
showBucket($it);
