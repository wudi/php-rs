<?php
// var_export quotes an object property name but prints an integer slot bare
// (ext/standard/var.c:507 php_object_element_export)
$x = new SplFixedArray(2);
$x[0] = 1;
$x[1] = 'a';
var_export($x);
echo "\n";

class P {
    public $n = 1;
}
$p = new P;
$p->{'0'} = 'zero';
var_export($p);
echo "\n";
