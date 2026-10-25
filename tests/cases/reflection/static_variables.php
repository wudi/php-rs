<?php
// getStaticVariables(): the declared initializer is the value before the
// function has run; `null` defaults render as `NULL`.
function test($a, $b = 1, $c = "") {
    static $var = 1;
}
var_dump((new ReflectionFunction("test"))->getStaticVariables());
class Test
{
    const A = 0;
    public function func()
    {
        static $a = array(self::A => 'a');
    }
}
print_r((new ReflectionMethod('Test', 'func'))->getStaticVariables());
