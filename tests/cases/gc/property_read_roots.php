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

interface ReadableItem {}
interface WritableItem {}
class Item implements ReadableItem, WritableItem {}
class_alias(Item::class, 'ItemAlias');

function read_named_argument(ItemAlias $value): void {
    echo gc_status()['roots'], "\n";
}

function read_intersection_argument(ReadableItem&WritableItem &$value): void {
    echo gc_status()['roots'], "\n";
}

$holder->item = new Item();
gc_collect_cycles();
$call = 'read_named_argument';
$call($holder->item);

$item = &$holder->item;
gc_collect_cycles();
read_intersection_argument($item);

function make_return_item(): Item {
    return new Item();
}

gc_collect_cycles();
$returned = make_return_item();
echo gc_status()['roots'], "\n";

function read_global_item(): Item {
    return $GLOBALS['item'];
}

gc_collect_cycles();
$global = read_global_item();
echo gc_status()['roots'], "\n";
var_dump($global === $item);
