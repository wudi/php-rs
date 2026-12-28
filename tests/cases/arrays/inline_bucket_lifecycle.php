<?php
// A copied iterator shares object identities but owns its keys and cursor.
$prefix = "row\0";
$rows = [];
for ($i = 0; $i < 17; ++$i) {
    $rows[$prefix . $i] = (object) ['id' => $i];
}
$it = new ArrayIterator($rows);
$seen = [];
foreach ($it as $key => $row) {
    $seen[] = [$key, $row === $rows[$key], $it->current() === $row];
}
echo json_encode($seen), "\n";
var_dump($it->valid(), $it->key(), $it->current());
foreach ($it as $row) {
    echo $row->id, ' ';
}
echo "\n";
$it->seek(3);
unset($it[$prefix . 3], $it[$prefix . 4]);
var_dump($it->current()->id);
$it->next();
var_dump($it->key(), $it->current()->id);
$it[-7] = (object) ['id' => 18];
$it[$prefix . 3] = (object) ['id' => 19];
$it['tail'] = 'done';
foreach ($it as $key => $row) {
    echo bin2hex((string) $key), '=', is_object($row) ? $row->id : $row, "\n";
}
var_dump(count($rows), $rows[$prefix . 3]->id);
unset($it, $rows, $row);

// Repeated string owners occur as both keys and values, around a hole.
$text = str_repeat('label', 3);
$labels = [$text => $text, 'gap' => 'x', -2 => $text, 'empty' => ''];
unset($labels['gap']);
$other = $labels;
$other[$text] .= '!';
unset($labels);
var_dump($other);
unset($other);

// A hole survives separation. The last repeated child retires before the tail.
final class BucketOwner {
    public function __construct(public string $label) {}
    public function __destruct() { echo "drop $this->label\n"; }
}

$key = str_repeat('key', 4);
$child = [$key => [new BucketOwner('child')], 'text' => $key];
$map = [$key => $child, 'gap' => 0, -1 => new BucketOwner('middle'), 'again' => $child];
unset($map['gap'], $child);
$copy = $map;
$copy['again'][$key][] = 'extra';
$copy['gap'] = $key;
var_dump(array_keys($copy), count($map['again'][$key]), count($copy['again'][$key]));
unset($copy);
$map['tail'] = [new BucketOwner('tail')];
unset($map);

// Shared references stay live while a copied nested value separates.
$shared = ['old'];
$map = [$key => &$shared, 'nested' => [$shared], 'end' => null];
$copy = $map;
$copy[$key][] = 'new';
$copy['nested'][0][] = 'private';
var_dump($shared, $map['nested'], $copy['nested']);
