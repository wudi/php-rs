<?php
$map = new WeakMap;
$keys = [new stdClass, new stdClass, new stdClass];
foreach ($keys as $i => $key) { $map[$key] = ['value' => $i]; }
$alias =& $map[$keys[2]];
unset($map[$keys[0]]);
for ($i = 0; $i < 24; $i++) {
    $key = new stdClass;
    $keys[] = $key;
    $map[$key] = $i;
}
$map[$keys[2]]['nested'] = 'written';
var_dump($alias);
$copy = clone $map;
$map[$keys[2]]['value'] = 'shared-reference';
var_dump($copy[$keys[2]]);
unset($map[$keys[2]]);
$map[$keys[2]] = 'new-entry';
$alias = 'detached';
var_dump($map[$keys[2]], $copy[$keys[2]]);
class WeakMapTypedSource { public int $value = 7; }
$typed = new WeakMapTypedSource;
$map[$keys[0]] = null;
$map[$keys[0]] =& $typed->value;
$map[$keys[0]] = '8';
var_dump($typed->value, $map[$keys[0]]);
try { $map[$keys[0]] = 'bad'; } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
var_dump($typed->value);
$map[$keys[0]] =& $typed->value;
++$map[$keys[0]];
var_dump($typed->value, $map[$keys[0]]);
$map[$keys[0]] += 2;
var_dump($typed->value, $map[$keys[0]]);
