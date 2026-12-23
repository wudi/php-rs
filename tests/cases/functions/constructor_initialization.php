<?php
class Record {
    public $name, $start, $length, $active;
    public function __construct($name, $start, $length, $active) {
        $this->name = $name;
        $this->start = $start;
        $this->length = $length;
        $this->active = $active;
    }
}
function record_at($name, $start, $end, $disabled) {
    return new Record($name, $start, $end - $start, !$disabled);
}
function extra_args($s) {
    return new Record($s, 1, 2, true, 5, 6, 7, 8, 9);
}
function named_args($s) {
    return new Record(length: 12, start: 10, name: $s, active: false);
}
function missing_arg($s) {
    return new Record($s, 1, 2);
}
for ($i = 0; $i < 400; $i++) {
    $item = record_at('key' . $i, $i, $i + 5, true);
    $extra = extra_args('extra');
    $named = named_args('named');
}
var_dump((array) $item, (array) $extra, (array) $named);
foreach ([['v', 1, 4, false], [['list'], 1, 4, true], ['wide', -1, PHP_INT_MAX, false],
          ['coerce', '2', '7', '0'], ['again', 2, 9, true]] as $args) {
    var_dump((array) record_at(...$args));
}
try {
    missing_arg('bad');
} catch (ArgumentCountError $e) {
    echo get_class($e), "\n";
}
class Reordered {
    public $a, $b;
    public function __construct($a, $b) {
        $this->b = $a;
        $this->a = $b;
    }
}
function swapped($a, $b) {
    return new Reordered($a, $b);
}
for ($i = 0; $i < 300; ++$i) $r = swapped($i, 20);
var_dump((array) $r);
