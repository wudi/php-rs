<?php
// php_usort sorts a duplicate (zend_array_dup), so a comparison callback
// still reaches the original array while it runs; sort()/ksort() mutate in
// place and reset the hash first, so their callbacks see no keys.
class Sorter {
    private $a = ['foo-test' => [1], '-' => [2], 'bar-test' => [3]];
    private function cmp($x, $y) {
        var_dump(isset($this->a[$x]), isset($this->a[$y]));
        return $x <=> $y;
    }
    function run() {
        uksort($this->a, [$this, 'cmp']);
        return array_keys($this->a);
    }
}
var_dump((new Sorter)->run());
