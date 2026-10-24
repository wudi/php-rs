<?php
// The `callable` ZPP check is the only conversion of the loader (so the
// "self" deprecation appears once), and autoloading walks the live loader
// list: a loader may register another one that runs for the same class.
class first
{
    public static function init()
    {
        spl_autoload_register(array('self', 'load'));
    }
    public static function load($class)
    {
    }
}
class second
{
    public static function init()
    {
        spl_autoload_register(array('self', 'load'));
    }
    public static function load($class)
    {
    }
}
first::init();
second::init();
var_dump(spl_autoload_functions());

spl_autoload_register(function ($name) {});
function inner_autoload($name)
{
    if ($name == 'A') {
        class A
        {
            function __construct()
            {
                echo "okey, ";
            }
        }
    } else {
        class B
        {
            function __construct()
            {
                die("error");
            }
        }
    }
}
spl_autoload_register(function ($name) {
    if ($name == 'A') {
        spl_autoload_register("inner_autoload");
    } else {
        spl_autoload_unregister("inner_autoload");
    }
});
$c = new A();
try {
    $c = new B();
} catch (Error $e) {
    echo "done\n";
}
