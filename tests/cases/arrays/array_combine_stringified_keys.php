<?php
// array_combine keys: only an int zval is used as-is; every other key is
// stringified (no null-offset deprecation) and then re-keyed through the
// symtable (array.c:7197).
class classA
{
    public function __toString(): string
    {
        return "Class A object";
    }
}
var_dump(array_combine([new classA(), true, null, 1.1, "2"], ['a', 'b', 'c', 'd', 'e']));
var_dump(array_combine([], []));
var_dump(array_combine([1], [2]));
