<?php
// CachingIterator::offset* take a string key (ZPP "S"), not a symtable key.
$it = new CachingIterator(new ArrayIterator([0, 'foo' => 1]), CachingIterator::FULL_CACHE);
foreach ($it as $v);
var_dump($it->offsetExists('0'), $it->offsetGet('foo'));
try {
    $it->offsetExists(new stdClass);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
try {
    $it->offsetGet([]);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump($it->offsetGet(null));
