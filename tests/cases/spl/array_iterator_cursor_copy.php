<?php
// A copied mixed table compacts holes. Nested traversal moves the shared cursor.
$source = ['gone' => 0, 'first' => (object)['n' => 1], 9 => (object)['n' => 2],
           '09' => (object)['n' => 3], -2 => (object)['n' => 4]];
unset($source['gone']);
$it = new ArrayIterator($source);
foreach ($it as $key => $value) {
    var_dump($key, $value === $source[$key], $it->key(), $it->current() === $value);
    if ($key === 'first') {
        foreach ($it as $inner) {
            if ($inner->n === 2) break;
        }
        unset($it[-2]);
        $it['last'] = $source[-2];
        $source['last'] = $source[-2];
    }
}
var_dump($it->valid(), $it->key());
$it[] = (object)['n' => 5];
var_dump($it->key(), $it->current()->n);
foreach ($it as $value) echo $value->n, "\n";

// Packed copies retain holes. Rewind starts at the first live entry and
// the next fetch must observe writes through an existing reference.
$alias = 'old';
$packed = [0, 'a', 2, &$alias, 'end'];
unset($packed[0], $packed[2]);
$it = new ArrayIterator($packed);
$view = clone $it;
foreach ($it as $k => $v) {
    var_dump($k, $v, $it->key());
    if ($k === 1) {
        $alias = 'new';
        $view[4] = 'updated';
    }
}
foreach ($view as $k => $v) var_dump($k, $v);
var_dump($packed, $it->getArrayCopy());
