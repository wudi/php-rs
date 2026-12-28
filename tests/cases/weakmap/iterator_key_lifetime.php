<?php
interface CursorItem {}
class CursorRecord implements CursorItem {
    public function read(): int { return 42; }
}

$map = new WeakMap();
$key = new CursorRecord();
$weak = WeakReference::create($key);
$map[$key] = ['count' => 1];
$items = new ArrayIterator([$key]);
unset($key);
foreach ($items as $item) {
    var_dump($weak === WeakReference::create($item), is_a($item, CursorItem::class),
        is_a('cursorrecord', CursorItem::class, true), class_exists('CURSORRECORD', false),
        method_exists($item, 'READ'), method_exists(CursorRecord::class, 'missing'));
    ++$map[$item]['count'];
}
unset($item);
var_dump(count($map), $map[$weak->get()]);
unset($items[0]);
var_dump(count($map), $weak->get());
