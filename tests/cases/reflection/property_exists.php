<?php
// property_exists: an ancestor's private property is invisible
// (`properties_info` lookup + `property_info->ce == ce` check)
class A { private $a; protected $b; public $c; }
class B extends A { private $c2; public $d; }
class C extends B {}
foreach ([['C', 'a'], ['C', 'b'], ['C', 'c'], ['C', 'c2'], ['C', 'd'], ['C', 'x'],
          ['A', 'a'], ['B', 'a'], ['B', 'c2']] as [$cl, $p]) {
    printf("%s::%s = %s\n", $cl, $p, var_export(property_exists($cl, $p), true));
}
$o = new C;
$o->dyn = 1;
printf("obj dyn = %s\n", var_export(property_exists($o, 'dyn'), true));
printf("obj priv = %s\n", var_export(property_exists($o, 'a'), true));
