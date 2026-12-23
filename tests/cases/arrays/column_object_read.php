<?php
class ColumnRow {
    public $id;
    public $name;
}
$rows = [];
for ($i = 0; $i < 200; ++$i) {
    $row = new ColumnRow;
    $row->id = $i;
    $row->name = "row$i";
    $rows[] = $row;
}
unset($row);
gc_collect_cycles();
$before = gc_status()['roots'];
$names = array_column($rows, 'name', 'id');
echo $names[199], ' ', gc_status()['roots'] - $before, "\n";

class ChangingRow {
    public function __isset($key) {
        return true;
    }
    public function __get($key) {
        global $source;
        $source = ['name' => 'new'];
        return "old-$key";
    }
}
$source = new ChangingRow;
$rows = [&$source];
var_dump(array_column($rows, 'name'), array_column($rows, 'name'));
