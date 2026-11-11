<?php
$x = new stdClass;
$f = function () use ($x) {};
$x->r = new ReflectionFunction($f);
$w = WeakReference::create($x);
unset($x, $f);
var_dump(gc_collect_cycles(), $w->get() === null);
