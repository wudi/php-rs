<?php
// Registering a view before the first read must leave the owner unpositioned.
$rows = range(10, 17);
unset($rows[0], $rows[1]);
$root = new ArrayIterator($rows);
$view = clone $root;
$view->seek(2);
$root->ksort();
var_dump($root->key(), $root->current(), $view->key(), $view->current());

// Promote an active local cursor from inside a keyed fetch. The clone has
// its own position even when an insertion compacts the owner's table.
$rows = [];
foreach (range('a', 'h') as $key) {
    $rows[$key] = (object) ['key' => $key];
}
$it = new ArrayIterator($rows);
foreach ($it as $key => $value) {
    echo $key, $value->key, ' ';
    if ($key === 'd') {
        $other = clone $it;
        $other->seek(5);
        unset($it['a'], $it['b']);
        $it['i'] = (object) ['key' => 'i'];
        echo $it->key(), $other->key(), ' ';
    }
}
echo "\n";
var_dump($it->valid(), $other->current()->key, array_keys($rows));

// Reconstruct a registered view. Shrinking its former owner must no longer
// clamp the new cursor, and an exhausted local cursor can see an append.
$x = 1;
$other->__construct([&$x, 2, 3, 4]);
$other->seek(3);
foreach (array_keys($it->getArrayCopy()) as $key) {
    unset($it[$key]);
}
var_dump($other->key(), $other->current());
$x = 9;
foreach ($other as $value) echo $value, ' ';
$other[] = 5;
var_dump($other->current());
$other->__construct([]);
var_dump($other->valid(), $other->key());

// A direct owner keeps its registered views across store replacement.
$root->__construct(range(20, 27));
$view->seek(6);
var_dump($root->key(), $view->current());
unset($root[7], $root[6], $root[5]);
$root[] = 'appended';
var_dump($view->key(), $view->current());
