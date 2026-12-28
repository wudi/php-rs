<?php
// Exercise short functions both before and after their call sites warm up.
function lookupRow($rows) {
    if (isset($rows[0]['key'])) return $rows[0]['key'];
    return isset($rows[1]['key']);
}

function checkedKey($key) {
    echo "key $key\n";
    return $key;
}

function hasFields($rows, $object) {
    return isset($rows[0], $rows[checkedKey(1)]['key'], $object?->items[checkedKey('x')]);
}

class SlotRecord {
    public function __construct(public array $items) {}
    public function contains($key): bool { return isset($this->items[$key]); }
}

$value = 'original';
$rows = [['key' => &$value], ['key' => 0]];
$record = new SlotRecord(['x' => false]);
for ($i = 0; $i < 300; ++$i) {
    $answer = lookupRow($rows);
    $present = $record->contains('x');
}
var_dump($answer, $present, $record->contains('missing'));
$copy = $rows;
$copy[0]['key'] = null;
$copy[1]['key'] = null;
var_dump($value, lookupRow($rows), lookupRow($copy));
foreach ([[], $copy, $rows] as $input) {
    var_dump(hasFields($input, null), hasFields($input, $record));
}

class OffsetProbe implements ArrayAccess {
    public function offsetExists(mixed $offset): bool {
        echo "exists $offset\n";
        if ($offset === 'fail') throw new RuntimeException($offset);
        return $offset === 'ok';
    }
    public function offsetGet(mixed $offset): mixed { throw new LogicException('unexpected read'); }
    public function offsetSet(mixed $offset, mixed $value): void {}
    public function offsetUnset(mixed $offset): void {}
}

function checkOffsets($probe, $key) {
    return isset($probe[$key], $probe['ok']) && !isset($probe['absent']);
}

$probe = new OffsetProbe();
foreach (['ok', 'missing', 'fail', 'ok'] as $key) {
    try { var_dump(checkOffsets($probe, $key)); }
    catch (Throwable $e) { echo $e->getMessage(), "\n"; }
}

// A null guard protects the member name and every remaining index.
// An inner isset must not change the outer guard's null result.
foreach ([null, $record] as $object) {
    $box = [$object];
    var_dump(isset($box[0]?->{checkedKey('items')}[checkedKey('x')]));
    var_dump(empty($box[0]?->items[checkedKey('x')]));
    var_dump($box[0]?->items[isset($record->items['x']) ? 'x' : 'y']);
}
