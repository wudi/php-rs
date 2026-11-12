<?php
// requires: ffi
$a = FFI::new('int[3]');
$a[0] = 10;
$a[1] = 20;
$a[2] = 30;
$p = $a + 1;
$q = $p - 1;
$r = 1 + $p;
var_dump($p[0], $q[0], $r[0]);
$p[0] = 42;
var_dump($a[1]);
var_export(FFI::new('int'));
echo "\n";
