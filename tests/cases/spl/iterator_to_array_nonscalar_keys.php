<?php
// iterator_to_array() stores keys through zend_symtable_update: a float key
// loses precision (deprecation) and a null key becomes "" (deprecation)
// before the array key is rejected.
function gen()
{
    yield "foo" => 0;
    yield 1 => 1;
    yield 2.5 => 2;
    yield null => 3;
    yield [] => 4;
    yield new stdClass => 5;
}
try {
    var_dump(iterator_to_array(gen()));
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
