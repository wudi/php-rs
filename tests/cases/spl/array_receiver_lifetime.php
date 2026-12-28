<?php
// The iterator takes a snapshot of the table, including its shared element.
$shared = 'first';
$input = ['removed' => 0, 'a' => &$shared, 'b' => (object) ['v' => 2]];
unset($input['removed']);
$it = new ArrayIterator($input);
$input['b'] = null;
$shared = 'after';
foreach ($it as $key => $value) {
    var_dump($key, $value, $it->key());
}
gc_collect_cycles();
$it->rewind();
var_dump($it->key(), $it->current());
$it->__construct([1, 2], ArrayIterator::STD_PROP_LIST);
$it->rewind();
var_dump($it->getFlags(), $it->key(), $it->current());

foreach ([new ArrayObject($input), new ArrayIterator($input)] as $container) {
    $container['self'] = $container;
    $weak[] = WeakReference::create($container);
}
unset($container);
gc_collect_cycles();
foreach ($weak as $ref) var_dump($ref->get() === null);
