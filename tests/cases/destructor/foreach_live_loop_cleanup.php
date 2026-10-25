<?php
// cleanup_live_vars(op_num, catch_op_num) frees the loops a try block
// abandons before the catch body runs (zend_execute.c:4891), so the
// iterator's destructor runs first -- and an exception it throws replaces the
// pending one.
class I extends ArrayIterator
{
    public function __destruct()
    {
        echo "dtor\n";
        throw new Error("from dtor");
    }
}

try {
    foreach (new I([1, 2]) as $x) {
        throw new Error("from body");
    }
} catch (Throwable $e) {
    echo "caught ", $e->getMessage(), "\n";
}
echo "end\n";
