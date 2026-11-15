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
