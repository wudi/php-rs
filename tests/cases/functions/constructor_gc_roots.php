<?php
class CellData {
    public $value, $label;
    public function __construct($value, $label) {
        $this->value = $value;
        $this->label = $label;
    }
}
function makeCell($value) {
    return new CellData($value, 'item');
}

for ($i = 0; $i < 300; ++$i) {
    $cell = makeCell($i);
}
unset($cell);
gc_collect_cycles();
$before = gc_status()['roots'];
$rows = [];
for ($i = 0; $i < 2000; ++$i) {
    $rows[] = makeCell($i);
}
echo gc_status()['roots'] - $before, " ", $rows[143]->value, "\n";
$weak = WeakReference::create($rows[108]);
unset($rows);
var_dump($weak->get());

// Passing an object switches the same call site back to ordinary construction.
for ($i = 0; $i < 200; ++$i) {
    $a = makeCell($i);
    $b = makeCell($a);
    $a->value = $b;
    unset($a, $b);
}
echo gc_collect_cycles(), "\n";
