<?php
class TypedRow {
    public $value = 4;
    public $items = [1, 2];
    function read(): int { return $this->value; }
    function pieces(): array { return $this->items; }
    function maybe(): false|string|null { return $this->value; }
    function union(): int|stdClass { return $this->value; }
    function implicit() {
        for ($i = 0; $i < 6; ++$i) {
            $this->value = $i === 5 ? '12' : $i;
            var_dump($this->read());
        }
    }
}
class OtherRow extends TypedRow {
    function read(): int { return 71; }
}
class HookedRow {
    public int $value { get { echo "hook\n"; return 72; } }
    function read(): int { return $this->value; }
}
function readRow($row) { return $row->read(); }
function discard($row) { $row->read(); }
$row = new TypedRow;
$row->implicit();
for ($i = 0; $i < 10; ++$i) {
    $copy = $row->pieces();
    $copy[0] = 42;
    var_dump($row->items[0]);
    $row->value = $i;
    var_dump(readRow($row));
    discard($row);
}
foreach ([new OtherRow, $row, new HookedRow, $row] as $r) {
    var_dump(readRow($r));
}
foreach ([1, 2, 3, 4, '52', [], 6] as $n) {
    $row->value = $n;
    try { var_dump(readRow($row)); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
    try { discard($row); } catch (TypeError $e) { echo "unused error\n"; }
}
foreach ([null, 'ab', 'cd', false, true, [], 'ok'] as $n) {
    $row->value = $n;
    try { var_dump($row->maybe()); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
}
foreach ([1, 2, 3, 4, new stdClass, '7', [], 5] as $n) {
    $row->value = $n;
    try { var_dump(get_debug_type($row->union())); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
}
$ref =& $row->value;
$ref = '42';
var_dump(readRow($row), $ref);
unset($row->value);
set_error_handler(function ($severity, $message) { echo $message, "\n"; });
try { readRow($row); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
restore_error_handler();
