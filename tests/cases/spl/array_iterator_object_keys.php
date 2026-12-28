<?php
// A direct iterator and two registered views walk the same object values.
class CursorItem {
    public function __construct(public int $id) {}
}
function visitItems(ArrayIterator $it, SplObjectStorage $index) {
    $seen = [];
    foreach ($it as $key => $item) {
        $seen[] = [$key, $it->key(), $item === $it->current(), $index[$item]];
        if ($item->id === 2) break;
    }
    var_dump($seen, $it->key());
    $it->next();
    var_dump($it->key(), $it->current()?->id);
}

$index = new SplObjectStorage();
$items = [];
foreach ([1, 2, 3, 4] as $id) {
    $item = new CursorItem($id);
    $items["item$id"] = $item;
    $index[$item] = $id * 10;
}
$owner = new ArrayObject($items);
$view = $owner->getIterator();
$other = $owner->getIterator();
$other->seek(3);
unset($owner['item3']);
visitItems(new ArrayIterator($items), $index);
visitItems($view, $index);
var_dump($other->key(), $other->current()->id);
$owner['item2'] = $items['item4'];
foreach ($view as $value) echo $value->id, "\n";
var_dump($view->valid(), $other->key(), count($index));
