<?php
// A finished generator has no execute_data: constructing any SPL delegating
// iterator over it, or appending it to an AppendIterator, throws
// "Cannot traverse an already closed generator" (zend_generator_get_iterator).
function g()
{
    yield 1;
}
$gen = g();
foreach ($gen as $v) {
}
try {
    new IteratorIterator($gen);
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}
$gen2 = g();
$ai = new AppendIterator();
$ai->append($gen2);
var_dump(iterator_to_array($ai));
try {
    iterator_to_array($ai);
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}
