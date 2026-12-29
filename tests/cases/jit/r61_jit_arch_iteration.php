<?php
class Item {
    function __construct(public string $name) {}
    function read(): string { return $this->name; }
}
class StopItem extends Item {
    function read(): string { throw new Exception($this->name); }
}
class PreviousKey {
    function __destruct() { echo "retired\n"; }
}
function visit($rows, &$lastKey, $mode = 0) {
    static $visits = 0;
    ++$visits;
    if ($mode === 1) $key =& $lastKey;
    if ($mode === 2) $key = new PreviousKey;
    $out = '';
    foreach ($rows as $key => $item) {
        $value = $item->read();
        $out .= "$key=$value,";
        if ($mode === 3 && $key === 'a') {
            unset($rows['b']);
            $rows['d'] = new Item('D');
        }
    }
    return $out;
}
$a = new Item('A');
$b = new Item('B');
$rows = ['a' => $a, 'b' => $b, 'c' => &$a];
$iterator = new ArrayIterator($rows);
$packed = [$a, $b, $a, $b];
unset($packed[1]);
for ($i = 0; $i < 140; ++$i) {
    $map = visit($rows, $key);
    $list = visit($packed, $key);
    $objects = visit($iterator, $key);
}
echo "$map|$list|$objects\n";
echo visit($iterator, $key, 1), $key, "\n";
echo visit($iterator, $key, 2), "\n";
echo visit($rows, $key, 3), '|', visit($iterator, $key, 3), "\n";
$a = new Item('changed');
echo visit($rows, $key), '|', visit($iterator, $key), "\n";
$iterator['c'] = new StopItem('stop');
try {
    visit($iterator, $key, 1);
} catch (Exception $e) {
    echo $key, ':', $iterator->key(), ':', $e->getMessage(), ':',
        implode('/', array_column($e->getTrace(), 'function')), "\n";
}
