<?php
// A full dense object map separates on both replacement and insertion.
final class LeafEntry {
    public function __construct(public int $id) {}
    public function __destruct() { echo "drop $this->id\n"; }
}

function put(array &$table, string $key, mixed $value): void {
    $table[$key] = $value;
}

$prefix = str_repeat("a\0", 5);
$table = [];
foreach (['0', '01', '-0', '-3', '', 'x', "x\0", $prefix] as $id => $key) {
    put($table, $key, new LeafEntry($id));
}
$original = $table;
put($table, str_repeat("a\0", 5), new LeafEntry(8));
$grown = $table;
put($grown, $prefix . 'tail', $table['01']);
var_dump(count($grown), $original[$prefix]->id, $table[$prefix]->id);

$it = new ArrayIterator($grown);
foreach ($it as $k => $v) {
    echo gettype($k), ' ', bin2hex((string) $k), ' ', $v->id, "\n";
}
var_dump($it->valid(), $it->key(), $it->current());
foreach ($it as $v) {
    echo $v->id;
}
echo "\n";
unset($it, $v, $grown);

// The first insertion into a full sparse copy can compact the buckets.
// Overwriting a surviving key must not append a second copy after a hole.
unset($table['01'], $table['x']);
$sparse = $table;
put($table, $prefix . 'tail', $prefix);
put($table, "x\0", $table['0']);
put($table, '01', null);
$table[] = 'append';
var_dump(array_keys($table), $table["x\0"] === $original[0]);
foreach (new ArrayIterator($sparse) as $key => $value) {
    echo bin2hex((string) $key), '=', $value->id, "\n";
}
unset($value, $sparse, $original);
echo "last owners\n";
unset($table);

// Keys and values can share the same counted buffer across multiple copies.
$labels = [$prefix => $prefix, 'hole' => null, 'b' => $prefix, 3 => false];
unset($labels['hole']);
$copy = $labels;
put($copy, $prefix . '!', $prefix);
$prefix[0] = 'z';
unset($labels);
var_dump($copy);
unset($copy);

// A reference in an iterator must remain live after a separating write.
$n = 10;
$refs = ['n' => &$n, 'obj' => new LeafEntry(9)];
$other = $refs;
put($other, 'new', 1);
foreach (new ArrayIterator($other) as $key => $value) {
    if ($key === 'n') {
        $n++;
        var_dump($value, $other['n'], $refs['n']);
    }
}
unset($refs, $other);

// Retire a single counted bucket, then release copies with resource owners.
$base = memory_get_usage();
$stream = fopen('php://memory', 'w+');
$rows = [];
for ($i = 0; $i < 256; ++$i) {
    $name = "名\0" . $i;
    $row = [$name => $name];
    $rows[] = $row;
    $row['stream'] = $stream;
    $rows[] = $row;
    $row[$name] = $stream;
    $rows[] = $row;
}
$live = memory_get_usage();
unset($row, $rows);
var_dump($live > $base, memory_get_usage() < $live, is_resource($stream));
fclose($stream);
