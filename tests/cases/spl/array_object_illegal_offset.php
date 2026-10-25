<?php
// zend_illegal_container_offset through spl_array (ext/spl/spl_array.c)
$ao = new ArrayObject([1, 2, 3]);
foreach (['read', 'write', 'ref', 'isset', 'unset'] as $op) {
    try {
        switch ($op) {
            case 'read': var_dump($ao[[]]); break;
            case 'write': $ao[[]] = 1; break;
            case 'ref': $r =& $ao[[]]; break;
            case 'isset': var_dump(isset($ao[[]])); break;
            case 'unset': unset($ao[[]]); break;
        }
        echo "$op: ok\n";
    } catch (TypeError $e) {
        echo "$op: ", $e->getMessage(), "\n";
    }
}
foreach (['offsetGet', 'offsetSet', 'offsetExists', 'offsetUnset'] as $m) {
    try {
        switch ($m) {
            case 'offsetGet': $ao->offsetGet([]); break;
            case 'offsetSet': $ao->offsetSet([], 1); break;
            case 'offsetExists': var_dump($ao->offsetExists([])); break;
            case 'offsetUnset': $ao->offsetUnset([]); break;
        }
        echo "$m: ok\n";
    } catch (TypeError $e) {
        echo "$m: ", $e->getMessage(), "\n";
    }
}
// a subclass that overrides offsetSet/offsetUnset takes the method path
class MyAO extends ArrayObject {
    public function offsetSet($k, $v): void { echo "ovr set\n"; }
    public function offsetUnset($k): void { echo "ovr unset\n"; }
}
$m = new MyAO([1]);
$m[[]] = 1;
unset($m[[]]);
var_dump($ao->getArrayCopy());
