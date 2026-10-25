<?php
// A reflection constructor that throws frees its object handle, so the next
// allocation reuses it (object store reuse order).
function test($class)
{
    try {
        $ref = new ReflectionClass($class);
    } catch (ReflectionException $e) {
        echo "e ", spl_object_id($e), "\n";
        return;
    }
    echo "ref ", spl_object_id($ref), "\n";
    $o = $ref->newInstance();
    echo "o ", spl_object_id($o), "\n";
}
class NoCtor {}
test('Nope');
test('NoCtor');
