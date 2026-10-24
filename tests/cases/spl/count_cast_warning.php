<?php
// php_get_long: count()'s return value goes through zval_get_long_func, which
// warns for an object and yields 1 (an array yields 0/1 silently).
class returnObject implements Countable
{
    #[ReturnTypeWillChange]
    function count() { return new stdClass; }
}
class returnArray implements Countable
{
    #[ReturnTypeWillChange]
    function count() { return [1, 2, 3]; }
}
class returnString implements Countable
{
    #[ReturnTypeWillChange]
    function count() { return "hello"; }
}
var_dump(count(new returnObject));
var_dump(count(new returnArray));
var_dump(count(new returnString));

// usort()/array_intersect_ukey() feed the callback result through the same
// conversion
var_dump(usort($a = [3, 1, 2], fn($x, $y) => new stdClass), $a);
