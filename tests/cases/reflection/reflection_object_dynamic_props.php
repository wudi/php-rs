<?php
// a dynamic property on a Reflected* object shows in var_dump (debug_info
// returns the declared slots plus the dynamic ones)
$rc = new ReflectionClass('stdClass');
$rc->x = 1;
var_dump($rc);

$m = new ReflectionMethod('DateTime', 'format');
$m->extra = [1, 2];
var_dump($m);
