<?php
$empty = [13 => 'removed'];
unset($empty[13]);
foreach ([new ArrayIterator($empty), new ArrayObject($empty, 0)] as $container) {
    foreach ($container as $v) echo "unexpected\n";
    $container[] = 'added';
    var_dump($container->getArrayCopy(), $empty);
}

$shared = 'before';
$object = new stdClass();
$data = ['deleted' => 1, 3 => &$shared, '03' => $object, 'tail' => 4];
unset($data['deleted']);
// Count the additional object owners before any writes to the copies.
$copy = array_replace($data, []);
debug_zval_dump($object);
$it = new ArrayIterator($data, 0);
debug_zval_dump($object);
$owner = new ArrayObject($data, ArrayObject::ARRAY_AS_PROPS);
debug_zval_dump($object);
unset($copy);
debug_zval_dump($object);
$owner->tail = 5;
$it[3] = 'after';
$it['03']->id = 6;
unset($data['tail']);
var_dump($data, $shared, $owner->getFlags(), $it->getFlags());
foreach ($it as $key => $value) {
    var_dump($key, $value);
    if ($key === 3) {
        unset($it['03']);
        $it[] = 'appended';
    }
}
var_dump($it->valid(), $it->key(), $it->current());
$it->rewind();
var_dump($it->key(), $it->current());

$view = $owner->getIterator();
$peer = $owner->getIterator();
$peer->seek(1);
foreach ($view as $key => $value) {
    var_dump($key, $value, $peer->key());
    if ($key === 3) $owner[] = 'new';
}
var_dump($view->valid(), $peer->current(), $owner->getArrayCopy());

class CustomCursor extends ArrayIterator {}
$owner = new ArrayObject([1, 2], 0, CustomCursor::class);
var_dump(get_class($owner->getIterator()));
$owner->__construct([2 => 3, 4 => 5], 0, ArrayIterator::class);
var_dump(get_class($owner->getIterator()), iterator_to_array($owner));
$sparse = range(0, 4);
unset($sparse[0], $sparse[3]);
$it = new ArrayIterator($sparse, ArrayIterator::STD_PROP_LIST);
foreach ($it as $key => $value) var_dump($key, $value);
$it->seek(1);
var_dump($it->key(), $it->current(), $it->getFlags());
