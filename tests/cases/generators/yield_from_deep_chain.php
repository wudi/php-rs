<?php
// A `yield from` chain's execute_data frames live on the heap in Zend, not on
// the C stack, so a 50000-deep chain resumes without reaching
// zend.max_allowed_stack_size.
ini_set("memory_limit", "512M");

function from($i)
{
    yield $i;
}

function gen($i = 0)
{
    if ($i < 50000) {
        yield from gen(++$i);
    } else {
        yield $i;
        yield from from(++$i);
    }
}

foreach (gen() as $v) {
    var_dump($v);
}
