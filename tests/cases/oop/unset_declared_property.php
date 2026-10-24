<?php
// unset() on a declared property: the slot is cleared, a typed property still
// reports as uninitialized (var_dump and reads), an untyped one is undefined.
class Typed
{
    public string $name = "x";
    public int $n;
}
$o = new Typed;
unset($o->name);
var_dump($o);
var_dump(isset($o->name));
try {
    var_dump($o->name);
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}

class Untyped
{
    public $name = "x";
}
$u = new Untyped;
unset($u->name);
var_dump($u);
var_dump($u->name);

class Magic
{
    public string $name;
    function __get($n)
    {
        return "magic:$n";
    }
}
$m = new Magic;
unset($m->name);
var_dump($m->name);
