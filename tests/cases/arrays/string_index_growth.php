<?php
// A short literal can outgrow its probe buffer before the next bucket resize.
function fields($id, $object) {
    return ['id' => $id, "a\0b" => $object, '01' => $id];
}

function putField(array &$map, string $name, $value) {
    $map[$name] = $value;
}

final class FieldOwner {
    public int $uninitialized;
    protected string $label = "a\0b";
    public function __construct(public int $id) {}
    public function __destruct() { echo "drop $this->id\n"; }
}

$owner = new FieldOwner(12);
for ($i = 0; $i < 128; ++$i) {
    $map = fields($i, $owner);
    foreach (['x', 'y', 'z', 'seven', 'eight'] as $name) {
        putField($map, $name, $i);
    }
    putField($map, "a\0" . chr(98), $owner);
}
$dense = $map;
putField($map, 'nine', $owner);
unset($dense['x'], $dense['seven']);
$sparse = $dense;
putField($dense, 'x', 9);
putField($dense, 'seven', 10);
var_dump(array_keys($map), array_keys($sparse), array_keys($dense), $map["a\0b"] === $dense["a\0b"]);

// Filter an uninitialized property and keep the protected name's NULs.
$cast = (array) $owner;
putField($cast, "\0*\0label", 'changed');
var_dump($cast);
unset($owner, $map, $dense);
echo "last copy\n";
unset($sparse);

// Separate a packed array with a hole, then write through a shared alias.
$n = 4;
$packed = [0, 1, &$n, 3];
unset($packed[1]);
$mixed = $packed;
foreach (['0', '2', '02', '-0', '-2', '+2', '2 ', "2\0", '9223372036854775808', ''] as $i => $key) {
    putField($mixed, $key, 20 + $i);
}
$mixed[] = 'tail';
var_dump($n, $packed, $mixed);

// Clear earlier GC candidates while the last table still owns the cycle.
// Releasing that bucket must put the shared object back in the root buffer.
$node = new stdClass;
$node->self = $node;
$weak = WeakReference::create($node);
$table = fields(7, $node);
$copy = $table;
putField($table, "a\0b", null);
unset($node, $table);
gc_collect_cycles();
unset($copy);
gc_collect_cycles();
var_dump($weak->get() === null);
