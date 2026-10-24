<?php
// ReflectionConstant / ReflectionClassConstant value rendering: engine
// constants are persistent, and doubles use `zero_frac=false`.
define('MY_USER_CONST', 42);
class Demo
{
    public const A = 2.0;
    public const B = 1.5;
    public const C = 1e20;
    public const D = NAN;
    public const E = [1, 2];
}
echo new ReflectionConstant('MY_USER_CONST');
echo new ReflectionConstant('NAN');
echo new ReflectionConstant('PHP_EOL');
echo new ReflectionConstant('E_ERROR');
echo new ReflectionClassConstant(Demo::class, 'A');
echo new ReflectionClassConstant(Demo::class, 'B');
echo new ReflectionClassConstant(Demo::class, 'C');
echo new ReflectionClassConstant(Demo::class, 'D');
echo new ReflectionClassConstant(Demo::class, 'E');
