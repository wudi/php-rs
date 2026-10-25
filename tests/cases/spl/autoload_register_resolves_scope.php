<?php
// A registered autoloader is resolved when it is registered, at the scope of
// the registering user code (zend_is_callable_ex uses the first parent user
// frame), so a protected method registered from inside its own class is called
// directly instead of through __call later (bug73896).
class Registrator
{
    public static function call($callable, array $args)
    {
        return call_user_func_array($callable, [$args]);
    }
}

class teLoader
{
    public function __construct()
    {
        Registrator::call('spl_autoload_register', [$this, 'autoload']);
    }

    public function __call($method, $args)
    {
        echo "__call $method\n";
        $this->doSomething();
    }

    protected function autoload($class)
    {
        echo "protected autoload($class)\n";
    }

    public function doSomething()
    {
        throw new teException();
    }
}

$teLoader = new teLoader();
try {
    new teChild();
} catch (Throwable $e) {
    echo "Exception: ", $e->getMessage(), "\n";
}

// a loader registered from global scope still goes through __call
class FromGlobal
{
    public function __call($m, $a) { echo "__call global $m\n"; }
    protected function autoload($class) { echo "protected global $class\n"; }
}
$g = new FromGlobal();
spl_autoload_register([$g, 'autoload']);
var_dump(spl_autoload_functions());
try {
    new FromGlobalMissing;
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}

// "self" resolves at the registering scope
class SelfLoader
{
    public static function init() { spl_autoload_register(['self', 'load']); }
    public static function load($class) { echo "self load $class\n"; }
}
SelfLoader::init();
var_dump(spl_autoload_functions()[2]);
try {
    new SelfMissing;
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
