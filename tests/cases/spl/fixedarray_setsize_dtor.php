<?php
// SplFixedArray::setSize runs the removed elements' destructors after the new
// size is in place (spl_fixedarray_dtor_range sets array->size = from first),
// so getSize() inside them sees the target, and a setSize() they issue is
// applied once they have all run (cached_resize).
class InvalidDestructor
{
    public function __construct(
        private int $desiredSize,
        private SplFixedArray $obj,
    ) {}

    public function __destruct()
    {
        echo "In destructor\n";
        $this->obj->setSize($this->desiredSize);
        echo "Destroyed, size is now still ", $this->obj->getSize(), "\n";
    }
}

class DestructorLogger
{
    public function __construct(private int $id) {}

    public function __destruct()
    {
        echo "Destroyed the logger with id ", $this->id, "\n";
    }
}

function test(int $desiredSize)
{
    $obj = new SplFixedArray(5);
    $obj[0] = str_repeat("A", 10);
    $obj[1] = new DestructorLogger(1);
    $obj[2] = str_repeat('B', 10);
    $obj[3] = new InvalidDestructor($desiredSize, $obj);
    $obj[4] = new DestructorLogger(4);
    $obj->setSize(2);
    echo "Size is now ", $obj->getSize(), "\n";
    echo "Done\n";
}

test(1);
test(2);
test(10);

// a clear destroys the elements backwards
class Backwards
{
    public function __construct(private int $id) {}
    public function __destruct() { echo "clear ", $this->id, "\n"; }
}
$arr = new SplFixedArray(3);
$arr[0] = new Backwards(0);
$arr[1] = new Backwards(1);
$arr[2] = new Backwards(2);
$arr->setSize(0);
echo "size ", $arr->getSize(), "\n";
