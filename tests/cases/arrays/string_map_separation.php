<?php
// Distinct string owners, embedded NULs and overlapping first/last words.
function fields(): array {
    $map = [];
    foreach ([3, 4, 7, 8, 9, 12, 15, 16, 17, 23, 24, 31, 32, 33] as $n) {
        $key = str_repeat('k', $n - 1) . "\0";
        $map[$key] = $key;
    }
    $map['01'] = false;
    $map['-1'] = null;
    return $map;
}

function rewrite(array $source): array {
    $copy = array_replace($source, []);
    $snapshot = $copy;
    foreach ($source as $key => $value) {
        if (is_string($value)) {
            $name = substr("!$value", 1);
            $copy[$name] = strlen($name);
            $name[0] = 'z';
            $copy[$name] = $value;
        }
    }
    unset($copy["kk\0"], $copy['01']);
    $sparse = $copy;
    $copy['01'] = 'back';
    $copy["kk\0"] = 'tail';
    $copy['1'] = 'integer';
    $copy[] = 'append';
    return [$snapshot === $source, $sparse, $copy];
}

$source = fields();
for ($i = 0; $i < 100; ++$i) {
    [$same, $sparse, $copy] = rewrite($source);
}
var_dump($same, serialize($source), serialize($sparse), serialize($copy));

// The first separating write can grow a full table or compact its holes.
foreach ([false, true] as $holes) {
    $map = $source;
    if ($holes) {
        unset($map["kk\0"], $map["kkk\0"]);
    }
    $held = $map;
    $map['new'] = str_repeat('v', 5);
    $map['new'] .= '!';
    var_dump(count($held), isset($held['new']), serialize(array_keys($map)), end($map));
}

// A leaf can own aliased objects, resources, scalar values and string keys.
class MapItem {
    public function __construct(public int $id) {}
    public function __destruct() { echo "drop $this->id\n"; }
}
$items = [];
for ($i = 0; $i < 32; $i++) {
    $items["item-$i"] = new MapItem($i);
}
$items['alias'] = $items['item-2'];
$items[5] = fopen('php://memory', 'w+');
$items['text'] = str_repeat('t', 10);
unset($items['item-3']);
$copy = array_replace($items, ['item-2' => false]);
unset($items);
$copy['alias']->id += 100;
var_dump(count($copy), is_resource($copy[5]), $copy['text'], $copy['item-2']);
unset($copy);

// An empty COW copy retains the append index even after its last unset.
$empty = ['name' => 0, 13 => 1];
unset($empty['name'], $empty[13]);
$copy = $empty;
$copy['x'] = 1;
$copy[] = 2;
$empty[] = 3;
var_dump($copy, $empty);
