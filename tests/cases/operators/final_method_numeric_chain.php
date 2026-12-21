<?php
final class FinalNumericChain {
    public function sum($a, $b, $c, $d) {
        return $a + $b + $c + $d;
    }
}

$object = new FinalNumericChain();
var_dump($object->sum(1, 2, 3, 4));
var_dump($object->sum(PHP_INT_MAX, 1, 2, 3));
