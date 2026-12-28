<?php
$empty = new ArrayIterator();
$copy = clone $empty;
var_dump(iterator_to_array($empty), $empty->valid(), $empty->key(), $empty->current());
$empty[] = 'first';
$copy->rewind();
var_dump($copy->current(), $empty->current());

$owner = new ArrayObject();
$view = $owner->getIterator();
$alias = $owner->__serialize()[1];
$view->rewind();
$owner['x'] = 1;
var_dump($view->key(), $view->current(), $alias);
$old = $owner->exchangeArray(['y' => 2, 'z' => 3]);
$view->rewind();
unset($owner['y']);
var_dump($old, $alias, $view->key(), $view->current());
var_dump(iterator_to_array((new SplFixedArray(0))->getIterator()));

// An iterator clone follows the original across later constructor calls.
$key = new stdClass();
$watch = WeakReference::create($key);
$it = new ArrayIterator([$key]);
$copy = clone $it;
unset($key);
$it->__construct(['next']);
var_dump($watch->get(), $copy->getArrayCopy());
$copy = clone $view;
$view->__construct(['replacement']);
var_dump($copy->getArrayCopy(), $owner->getArrayCopy());

interface StoreItem {}
class StoreKey implements StoreItem {}
class ChildKey extends StoreKey {}

$strong = new SplObjectStorage();
$weak = new WeakMap();
foreach (['left', 'middle', 'right'] as $name) {
    $item = new ChildKey();
    $strong[$item] = $name;
    $weak[$item] = strtoupper($name);
}
unset($item);
$strong->seek(1);
$middle = $strong->current();
$watch = WeakReference::create($middle);
unset($strong[$middle], $middle);
var_dump($watch->get(), count($weak), is_subclass_of(ChildKey::class, StoreKey::class));
foreach ($strong as $key) {
    var_dump($strong->getInfo(), $weak[$key], is_a($key, StoreItem::class),
        class_exists('childkey', false), interface_exists('storeitem', false));
}
unset($strong);
var_dump(count($weak));
unset($key);
var_dump(count($weak));
