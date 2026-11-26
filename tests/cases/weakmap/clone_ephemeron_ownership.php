<?php
$map = new WeakMap;
$key = new stdClass;
$weak = WeakReference::create($key);
$map[$key] = $key;
$copy = clone $map;
unset($key);
gc_collect_cycles();
var_dump(count($map), count($copy), $weak->get() === null);
$key = new stdClass;
$weak = WeakReference::create($key);
$map[$key] = ['key' => $key];
$alias =& $map[$key];
unset($key);
gc_collect_cycles();
var_dump(count($map), $weak->get() === null);
unset($alias);
gc_collect_cycles();
var_dump(count($map), $weak->get() === null);
