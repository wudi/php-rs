<?php
// A constructor that throws releases the half-built object: the object store
// reuses its handle for the next allocation.
class A
{
    public function __construct()
    {
        throw new Exception("x");
    }
}
try {
    new A;
} catch (Exception $e) {
    echo "caught\n";
}
$a = new stdClass;
echo spl_object_id($a), "\n";
$b = new stdClass;
echo spl_object_id($b), "\n";
