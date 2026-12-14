<?php
class IdentityObject {}
$objects = [new IdentityObject, new IdentityObject, new IdentityObject];
gc_collect_cycles();
$before = gc_status()['roots'];
foreach ([0, 1, 2] as $i) {
    $number = spl_object_id($objects[$i]);
    $hash = spl_object_hash($objects[$i]);
    var_dump($hash === sprintf('%016x0000000000000000', $number));
}
var_dump(gc_status()['roots'] - $before);
$alias =& $objects[0];
gc_collect_cycles();
$before = gc_status()['roots'];
var_dump(spl_object_id($alias) === spl_object_id($objects[0]));
var_dump(gc_status()['roots'] - $before);
