<?php
class PropertyHolder {
    public object $item;

    public function __construct() {
        $this->item = new stdClass();
    }
}

$holder = new PropertyHolder();
gc_collect_cycles();
$literal = $holder->item;
echo gc_status()['roots'], "\n";

gc_collect_cycles();
$name = 'item';
$dynamic = $holder->$name;
echo gc_status()['roots'], "\n";
var_dump($literal === $dynamic);

function read_property_argument(object $value): void {
    echo gc_status()['roots'], "\n";
}

gc_collect_cycles();
$call = 'read_property_argument';
$call($holder->item);
