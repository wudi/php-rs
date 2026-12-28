<?php
function pairs($rows) {
    $out = '';
    foreach ($rows as $i => [, $text, $flag]) {
        $out .= "$i:$text" . ($flag ? '+' : '-');
    }
    return $out;
}

function triples($rows) {
    $out = '';
    foreach ($rows as [$a, $b, $c]) {
        $out .= "$a:$b:$c;";
    }
    return $out;
}

$rows = [[0, 'first long counted string', true], [1, 'second', false]];
for ($i = 0; $i < 120; ++$i) {
    $a = pairs($rows);
    $b = triples($rows);
}
var_dump($a, $b);
$copy = $rows;
$flag = true;
$rows[1][2] = &$flag;
$rows[0][1] .= '!';
$iterator = new ArrayIterator($rows);
var_dump(pairs($iterator), $iterator->valid(), pairs($copy));
$flag = false;
var_dump(pairs($rows), triples($rows));

// A missing second column must warn once, after binding the first.
unset($rows[1][2]);
set_error_handler(function ($level, $message) {
    echo $message, "\n";
    return true;
});
var_dump(pairs($rows));
restore_error_handler();

class Item {
    public static int $released = 0;
    public ?self $link = null;
    public function __construct(public int $id) {}
    public function id() { return $this->id; }
    public function __destruct() { ++self::$released; }
}

function visit($items) {
    $out = '';
    foreach ($items as $key => $item) {
        $out .= $key . $item->id();
    }
    return $out;
}

$items = ['first' => new Item(1), 'middle' => new Item(2), 'last' => new Item(3)];
$items['middle']->link = $items['middle'];
$weak = WeakReference::create($items['middle']);
$cursor = new ArrayIterator($items);
for ($i = 0; $i < 120; ++$i) {
    $result = visit($i % 2 ? $items : $cursor);
}
unset($items['middle']);
$items['again'] = &$items['first'];
var_dump($result, visit($items), visit($cursor), $weak->get()->id());
unset($cursor, $items);
var_dump(Item::$released);
gc_collect_cycles();
var_dump($weak->get(), Item::$released);
