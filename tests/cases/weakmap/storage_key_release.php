<?php
interface StorageMarker {}
class StorageBase implements StorageMarker {}
class StorageKey extends StorageBase {}

$key = new StorageKey();
$weak = WeakReference::create($key);
$map = new WeakMap();
$map[$key] = null;
$storage = new SplObjectStorage();
$storage[$key] = ['first'];
$storage[$key] = ['updated'];
$copy = clone $storage;
unset($key);
$storage->rewind();
var_dump($storage->getInfo(), get_class($storage->current()),
    get_parent_class($storage->current()), is_a($weak->get(), StorageMarker::class),
    is_subclass_of($weak->get(), StorageBase::class), count($map), isset($map[$weak->get()]));
unset($storage[$weak->get()]);
var_dump(count($storage), $copy[$weak->get()], count($map));
unset($copy);
gc_collect_cycles();
var_dump($weak->get(), count($map));
