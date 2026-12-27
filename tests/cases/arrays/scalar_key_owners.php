<?php
// Separating a mixed-key table during iteration preserves the old owner.
class ScalarRows {
    public array $rows = [];
    public int $sum = 0;
    public bool $ready = false;
    public ?string $label = null;
    public array $other = ['initial' => 1];

    public function __destruct() {
        echo count($this->rows), '/', count($this->other), "\n";
    }
}

$row = new ScalarRows();
$key = str_repeat("A\0", 5);
for ($i = 0; $i < 33; ++$i) {
    $name = match ($i % 4) {
        0 => $i,
        1 => $i === 1 ? $key : "field.$i",
        2 => chr($i),
        3 => "0$i",
    };
    $row->rows[$name] = $i;
}
unset($row->rows[8], $row->rows['field.17']);
$weak = WeakReference::create($row);
$copy = clone $row;
foreach ($row->rows as $name => $value) {
    if ($value === 0) {
        unset($row->rows[$name]);
        $row->rows[$name] = 42;
        $row->other[] = 2;
    }
    $row->sum += $value;
}
debug_zval_dump($key);
var_dump($row->sum, array_sum($row->rows), array_sum($copy->rows), array_key_last($row->rows));
unset($row);
debug_zval_dump($key);
var_dump($weak->get());
unset($copy);
debug_zval_dump($key);
