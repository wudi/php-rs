<?php
function observe(ArrayIterator $it): void {
    var_dump($it->valid(), $it->key(), $it->current(), $it->key());
}

// Direct and view cursors can land on holes between positioning and reading.
foreach ([false, true] as $view) {
    $v = 'original';
    $source = ['01' => 1, 'b' => 2, 9 => &$v, 'last' => 4];
    $owner = $view ? new ArrayObject($source) : new ArrayIterator($source);
    $it = $view ? $owner->getIterator() : $owner;
    $it->rewind();
    unset($owner['01'], $owner['b']);
    $v = 'updated';
    observe($it);
    $it->next();
    observe($it);
    $it->next();
    observe($it);
    $owner[] = 'appended';
    observe($it);
    var_dump($source, iterator_to_array($it));
    unset($source, $owner, $it, $v);
}

$rows = new RecursiveArrayIterator(['01' => ['first'], 8 => ['second']]);
foreach ($rows as $key => $row) {
    var_dump($key, $rows->key(), $rows->hasChildren(), $rows->getChildren()->current());
}
$values = new ArrayObject([1, 2, 3]);
$view = $values->getIterator();
foreach ($view as &$item) {
    $item *= 10;
}
unset($item);
$view->rewind();
observe($view);
var_dump($values->getArrayCopy());

// Native collection preserves reference wrappers in both output modes.
$n = 1;
$array = new ArrayObject(['name' => &$n]);
$it = $array->getIterator();
$named = iterator_to_array($it);
var_dump($it->valid(), $it->key());
$list = iterator_to_array($array, false);
$named['name'] = 2;
var_dump($n, $list[0]);
$list[0] = 3;
var_dump($named['name'], $array['name']);

class ProjectedIterator extends ArrayIterator {
    public function current(): mixed { return strtoupper(parent::current()); }
    public function key(): string { echo "key\n"; return 'k' . parent::key(); }
}
$projection = new ProjectedIterator(['a', 'b']);
var_dump(iterator_to_array($projection, false), iterator_to_array($projection));
