<?php
// Destructors: ctor failure skips the dtor; private/protected dtors are only
// called from an accessible scope and are skipped (with a warning) at shutdown
class Ok
{
    function __construct()
    {
        echo "Ok ctor\n";
    }
    function __destruct()
    {
        echo "Ok dtor\n";
    }
}
class Fails
{
    function __construct()
    {
        throw new Exception("boom");
    }
    function __destruct()
    {
        echo "Fails dtor (must not run)\n";
    }
}
class Prot
{
    protected function __destruct()
    {
        echo "Prot dtor\n";
    }
}
class Priv
{
    private function __destruct()
    {
        echo "Priv dtor\n";
    }
}
class Scoped
{
    protected function __destruct()
    {
        echo "Scoped dtor\n";
    }
    static function drop()
    {
        $x = new Scoped;
        $x = null;
    }
}

$o = new Ok;
$o = null;

try {
    new Fails;
} catch (Exception $e) {
    echo "caught: ", $e->getMessage(), "\n";
}

Scoped::drop();

$p = new Prot;
$q = new Priv;
echo "end\n";
