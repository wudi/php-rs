<?php
class Rows extends ArrayIterator {
    public function itemName() { return $this->key(); }
}

$values = [2 => null, 3 => 'a', 4 => 'b', 5 => 'c'];
foreach (['key', 'valid', 'current', 'rewind', 'next'] as $method) {
    $it = new Rows($values, ArrayIterator::STD_PROP_LIST);
    var_dump($it->$method(), $it->key(), $it->valid(), $it->current());
    unset($it[$it->key()]);
    $view = clone $it;
    $view->rewind();
    var_dump($it->valid(), $it->key(), $it->current());
    $it->next();
    var_dump($it->key(), $view->key());
}

$rows = new Rows(['a' => (object)['id' => 1], 'b' => (object)['id' => 2]]);
$outer = new IteratorIterator(new IteratorIterator($rows));
foreach (['itemName', 'ITEMNAME', 'missing', str_repeat('x', 130)] as $name) {
    var_dump(method_exists($outer, $name));
}
$long = str_repeat('Field', 30);
$props = (object) ['empty' => null, $long => false];
var_dump(property_exists($props, 'empty'), property_exists($props, $long),
         property_exists($props, strtolower($long)), property_exists($props, "\0hidden"));

// Autoload can change the variables supplying the lookup without changing
// the requested member. Property names are case sensitive.
$method = 'ITEMNAME';
$property = 'Field';
spl_autoload_register(function ($class) use (&$method, &$property) {
    if ($class === 'LoadedRows') {
        $method = 'missing';
        class LoadedRows extends Rows {}
    } elseif ($class === 'LoadedFields') {
        $property = 'field';
        class LoadedFields { public $Field; }
    }
});
var_dump(method_exists('LoadedRows', $method), property_exists('LoadedFields', $property));

foreach ($rows as $key => $row) {
    if ($key === 'a') {
        $view = clone $rows;
        $view->rewind();
        $rows['c'] = (object)['id' => 3];
    }
    var_dump($key, $row->id, $rows->itemName(), $view->key());
}
$rows['d'] = null;
var_dump($rows->valid(), $rows->key(), $rows->current());
