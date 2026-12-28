<?php
class PrivateBase {
    private int $value = 0;
    function storePrivate($other, $n) { $other->value = $n; }
    function readPrivate() { return $this->value; }
}
class RecordBase extends PrivateBase {
    public int $value = 0;
    public array $items = [];
}
class ShiftedRecord {
    public int $pad = 17;
    public array $items = [];
    public int $value = 0;
}
class AdjustedRecord extends RecordBase {
    public int $value = 0 {
        set { $this->value = $value + 10; }
    }
}
class RestrictedRecord {
    public private(set) int $value = 0;
}
function storeRecord($record, $n) {
    $record->value = $n;
    return $record->value;
}
function storeItem($record, $n) {
    $record->items[0] = $n;
    $record->items[1] = $n;
    unset($record->items[0]);
    return $record->items[1];
}

$records = [];
for ($i = 0; $i < 24; ++$i) {
    $class = "Record$i";
    eval("class $class extends RecordBase {}");
    $records[] = new $class;
}
$records[] = $shifted = new ShiftedRecord;
$total = 0;
for ($i = 0; $i < 40; ++$i) {
    foreach ($records as $j => $record) {
        $total += storeRecord($record, 100 * $i + $j);
        $total += storeItem($record, $record->value + 1);
    }
}
var_dump($total, $shifted->pad, $shifted->items, $records[0]->value, $records[23]->items);
// The same receiver and name select different slots in the ancestor's scope.
$writer = new PrivateBase;
for ($i = 0; $i < 120; ++$i) {
    $record = $records[$i % 24];
    $writer->storePrivate($record, $i);
    storeRecord($record, $i + 1);
}
var_dump($record->readPrivate(), $record->value);
$alias =& $records[3]->value;
var_dump(storeRecord($records[3], "52"), $alias, storeRecord(new AdjustedRecord, 2));
foreach ([[$records[4], []], [new RestrictedRecord, 6]] as [$record, $value]) {
    try {
        storeRecord($record, $value);
    } catch (Error $e) {
        echo get_class($e), " ", $e->getMessage(), "\n";
    }
}

class Holder {
    public RecordBase $record;
    function setRecord(RecordBase $record): self {
        $this->record = $record;
        return $this;
    }
    function current() { return $this->record->value; }
}
function updateHolder($holder, $record) {
    $holder->setRecord($record);
    return $holder->current();
}
$holder = new Holder;
for ($i = 0; $i < 200; ++$i) {
    $total += updateHolder($holder, $records[$i % 24]);
}
var_dump($total, updateHolder($holder, $holder->record));
try {
    updateHolder($holder, $shifted);
} catch (TypeError $e) {
    echo get_class($e), " ", $holder->current(), "\n";
}
