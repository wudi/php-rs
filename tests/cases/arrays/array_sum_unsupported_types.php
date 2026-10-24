<?php
// php_array_binop clears the operator's exception and backs a non-numeric
// string out with 0 and a resource with its id; an object is cast to a number
// or warned about by class name (array.c:6510).
class S
{
    public function __toString(): string
    {
        return "7";
    }
}
foreach ([['5abc'], ['abc'], ['5'], [''], [true], [null], [[1]], [new stdClass], [new S]] as $case) {
    var_dump(array_sum($case));
    var_dump(array_product($case));
}
var_dump(array_sum([]), array_product([]));
