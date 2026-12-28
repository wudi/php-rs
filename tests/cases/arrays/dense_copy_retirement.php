<?php
// Keep both sides of a full-table separation alive through iteration.
function extendMap(array $map, string $key, mixed $value): array {
    $map[$key] = $value;
    return $map;
}

function showEntries(array $values): void {
    $it = new ArrayIterator($values);
    foreach ($it as $key => $value) {
        echo bin2hex((string) $key), '=', json_encode($value), "\n";
    }
    var_dump($it->valid(), $it->key());
}

$packed = [null, true, 0, -3, 0.25, false, PHP_INT_MIN, PHP_INT_MAX];
$copy = $packed;
$copy[] = 9;
unset($copy[2]);
showEntries($packed);
showEntries($copy);

$map = [];
foreach ($packed as $i => $v) {
    $map["k\0" . $i] = $v;
}
$grown = extendMap($map, '08', 'added');
showEntries($map);
showEntries($grown);

final class EntryOwner {
    public function __construct(public int $id) {}
    public function __destruct() { echo "drop ", $this->id, "\n"; }
}

$shared = 12;
$map["k\0" . 0] = new EntryOwner(1);
$map["k\0" . 1] = [[new EntryOwner(2)]];
$map["k\0" . 2] =& $shared;
$map["k\0" . 3] = new EntryOwner(3);
$next = extendMap($map, 'new', $map["k\0" . 1]);
$next["k\0" . 1][0][] = 'detached';
$next["k\0" . 2]++;
unset($next["k\0" . 3]);
var_dump($shared, $map["k\0" . 2], count($map["k\0" . 1][0]));
showEntries($next);
unset($map);
echo "original gone\n";
unset($next);
echo "copy gone\n";

// Retain keys as values as well, then retire many independent buffers.
$base = memory_get_usage();
$rows = [];
for ($i = 0; $i < 512; $i++) {
    $key = "row\0" . $i;
    $rows[] = extendMap($grown, $key, $key);
}
$live = memory_get_usage();
unset($rows);
var_dump($live > $base, memory_get_usage() < $live);
