<?php
// zend_user_it_get_current_data caches the inner iterator's current() value
// until the next rewind()/next(), so NoRewindIterator::current() does not run
// it twice for the same position.
class ArrayIteratorEx extends ArrayIterator
{
    function rewind(): void { echo __METHOD__, "\n"; parent::rewind(); }
    function valid(): bool { echo __METHOD__, "\n"; return parent::valid(); }
    function current(): mixed { echo __METHOD__, "\n"; return parent::current(); }
    function key(): string|int|null { echo __METHOD__, "\n"; return parent::key(); }
    function next(): void { echo __METHOD__, "\n"; parent::next(); }
}

$it = new NoRewindIterator(new ArrayIteratorEx(range(0, 2)));
foreach ($it as $v) {
    var_dump($v);
    if ($v > 0) {
        break;
    }
}
foreach ($it as $v) {
    var_dump($v);
}
