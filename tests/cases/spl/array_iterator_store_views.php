<?php
class RowCursor extends ArrayIterator {}
class Rows extends ArrayObject {
    public string $label = 'rows';
}

$number = 2;
$source = ['first' => 1, 'shared' => &$number, 'skip' => 3, 'last' => 4];
$rows = new Rows($source, ArrayObject::ARRAY_AS_PROPS, RowCursor::class);
$rows->first = 10;
$source['last'] = 40;
$view = $rows->getIterator();
$other = $rows->getIterator();
$other->seek(1);
var_dump($view::class, $view->getFlags(), $rows->label, $rows->first, $source['first']);

foreach ([$view, new RowCursor($source, ArrayIterator::ARRAY_AS_PROPS)] as $it) {
    try {
        foreach ($it as $key => $value) {
            echo "$key=$value ", $it->key(), "\n";
            if ($key === 'first') {
                unset($it['skip']);
                $it[] = 5;
                ++$number;
            }
            if ($key === 'last') throw new RuntimeException('break');
        }
    } catch (RuntimeException $e) {
        var_dump($e->getMessage(), $it->key(), $other->current());
    }
    foreach ($it as &$value) $value *= 2;
    unset($value);
    var_dump($it->getArrayCopy(), $number);
}

$copy = clone $rows;
$copy->setFlags(ArrayObject::STD_PROP_LIST);
var_dump((array) $copy, $copy->getIteratorClass(), $rows->getFlags());
$view->__construct(['local' => 7]);
$rows->exchangeArray(['new' => 8]);
$other->rewind();
var_dump($view->current(), $other->key(), $other->current());
$restored = unserialize(serialize($rows));
var_dump($restored->getIterator()::class, $restored->new);
$restored->setIteratorClass(ArrayIterator::class);
var_dump($restored->getIteratorClass(), $restored->__serialize()[3],
         unserialize(serialize($restored))->getIterator()::class);
