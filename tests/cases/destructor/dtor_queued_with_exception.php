<?php
// A destructor runs synchronously at the op that frees the zval, even while an
// exception is pending; its own exception is chained onto the pending one, so
// both are reported at shutdown instead of one landing inside __toString().
class Late
{
    public function __destruct()
    {
        echo "late dtor\n";
        throw new Error("late");
    }
}

class Early
{
    public $late;
    public function __construct()
    {
        $this->late = new Late();
    }
    public function __destruct()
    {
        echo "early dtor\n";
        throw new Error("early");
    }
}

function f()
{
    $e = new Early();
    throw new Error("body");
}

try {
    f();
} catch (Throwable $e) {
    echo "caught ", $e->getMessage(), "\n";
}

$tmp = new Early();
unset($tmp);
echo "end\n";
