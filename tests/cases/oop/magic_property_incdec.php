<?php
// ++/-- and assign-op on an overloaded property read via __get (BP_VAR_R,
// no "Indirect modification" notice) and write back via __set
class Test
{
    private $real = 2;
    function __set($p, $v)
    {
        echo "__set($p)\n";
        $this->real = $v;
    }
    function __get($p)
    {
        echo "__get($p)\n";
        return $this->real;
    }
}
$o = new Test;
var_dump($o->a++);
var_dump($o->a);
var_dump(++$o->a);
var_dump($o->a);
var_dump($o->a += 10);
var_dump($o->a);
var_dump($o->a--);
var_dump($o->a);

// a real property still goes through storage, not __get
class Plain
{
    public $x = 1;
}
$p = new Plain;
$p->x++;
var_dump($p->x);
$p->x += 5;
var_dump($p->x);

// writing into a magic property's array value still warns
class Arr
{
    function __get($p)
    {
        return [1];
    }
    function __set($p, $v)
    {
    }
}
$a = new Arr;
$a->list[0] = 5;
