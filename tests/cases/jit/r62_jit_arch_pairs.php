<?php
class Entry {
    function __construct(public string $value) {}
    function read(): string { return $this->value; }
}
class Entries implements IteratorAggregate {
    function __construct(public array $data) {}
    function getIterator(): Traversable { return new ArrayIterator($this->data); }
}
class Retired {
    function __construct(private string $label) {}
    function __destruct() { echo $this->label, "\n"; }
}
function collect($items, &$last, $mode = 0) {
    static $visits = 0;
    ++$visits;
    if ($mode === 1) $key =& $last;
    if ($mode === 2) {
        $item = new Retired('value');
        $key = new Retired('key');
    }
    $text = '';
    foreach ($items as $key => $item) {
        $value = $item->read();
        $text .= "$key=$value;";
        if ($mode === 3 && $key === 'a') {
            $items->seek(1);
            $items['e'] = new Entry('E');
        }
        if ($mode === 4 && $key === 'a') {
            unset($items['a'], $items['c']);
        }
    }
    return $text;
}
function snapshot($items) {
    $text = '';
    foreach ($items as $key => $item) {
        $value = $item->read();
        $text .= "$key=$value;";
    }
    return $text;
}
$a = new Entry("A");
$b = new Entry("B");
$data = ['a' => $a, 'b' => $b, 'c' => $a, 'd' => &$b];
$aggregate = new Entries($data);
$iterator = new ArrayIterator($data);
for ($i = 0; $i < 140; ++$i) {
    $x = collect($aggregate, $last);
    $y = collect($data, $last);
    $z = collect($iterator, $last);
    $w = snapshot($data);
}
echo "$x|$y|$z|$w\n";
$b = new Entry("new");
echo collect($aggregate, $last, 1), $last, "\n";
echo collect($iterator, $last, 2), "\n";
echo collect($iterator, $last, 3), "\n";
echo collect($iterator, $last, 4), "\n";
var_dump($iterator->key(), $iterator->valid());
$view = new ArrayObject(["nul\0key" => $a, 9 => $b, 'last' => $a]);
echo collect($view->getIterator(), $last, 1), $last, "\n";
gc_collect_cycles();
echo snapshot($data), "\n";
