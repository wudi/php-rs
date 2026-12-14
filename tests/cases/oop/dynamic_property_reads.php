<?php
#[AllowDynamicProperties]
class DynamicRow {
    function read() { return $this->value; }
}
class DeclaredRow { public int $value = 33; }
class ExtendedRow extends stdClass {}
class HiddenRow { private int $value = 44; }
class HookedRow {
    public int $value { get { echo "hook\n"; return 55; } }
}
class MagicRow extends DynamicRow {
    function __get($name) { echo "get $name\n"; return 66; }
    function __isset($name) { echo "isset $name\n"; return false; }
}
function readRow($row) { return $row->value; }
function defaultRow($row) { return $row->value ?? 'missing'; }
function writeRow($row, $value) { $row->value = $value; }
set_error_handler(static function ($level, $message) { echo $message, "\n"; });
$a = new DynamicRow;
$b = new DynamicRow;
$a->value = 11;
$b->other = -1;
$b->value = 22;
$std = (object)['value' => 77, '1' => 'numeric'];
$magic = new MagicRow;
foreach ([$a, new DeclaredRow, $b, $std, $magic, new HiddenRow, new HookedRow, $a] as $row) {
    var_dump(defaultRow($row));
    try {
        var_dump(readRow($row));
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
}
$magic->value = 88;
var_dump($magic->read(), defaultRow($magic));
unset($magic->value);
var_dump($magic->read(), defaultRow($magic));
foreach ([$a, $std] as $row) {
    unset($row->value);
    var_dump(readRow($row), defaultRow($row));
    for ($i = 0; $i < 32; ++$i) $row->{"other$i"} = $i;
    writeRow($row, 9);
    writeRow($row, 10);
    var_dump(readRow($row));
    $alias =& $row->value;
    $snapshot = readRow($row);
    writeRow($row, null);
    var_dump($snapshot, $alias, defaultRow($row));
    $alias = [1, 2];
    $snapshot = readRow($row);
    $alias[] = 3;
    var_dump($snapshot, readRow($row));
    unset($alias);
}
var_dump($std->{'1'});
class RowChild {
    function __destruct() { echo "released\n"; }
}
function &rowAlias(&$value) { return $value; }
foreach ([new DynamicRow, new stdClass, new ExtendedRow] as $row) {
    $row->value = 0;
    $word = str_repeat('x', 5);
    writeRow($row, $word);
    $row->value = $word . 'y';
    var_dump($word, $row->value);
    var_dump($row->value = $word . 'z', $row->value);
    $source = [1, 2];
    $row->value = $source;
    $row->value = $source;
    $row->value[] = 3;
    var_dump($source, $row->value);
    $row->value = new RowChild;
    $row->value = [4, 5];
    var_dump($row->value);
    $row->value = rowAlias($word);
    $word = 'changed';
    var_dump($row->value);
    $child = new RowChild;
    $row->value = $child;
    $row->value = 7;
    var_dump($row->value);
    unset($child);
    $row->value =& $word;
    $row->value = 'through reference';
    var_dump($word);
    unset($row->value);
}
$row = (object)['value' => new RowChild];
$row = $row->value;
echo get_class($row), "\n";
unset($row);
restore_error_handler();
