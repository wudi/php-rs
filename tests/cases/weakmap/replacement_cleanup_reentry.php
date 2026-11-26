<?php
$map = new WeakMap;
$key = new stdClass;
$other = new stdClass;
$map[$other] = 'other';
class WeakMapReenterValue {
    function __destruct() {
        global $map, $key, $other, $grown;
        echo "cleanup\n";
        var_dump($map[$key]);
        unset($map[$other]);
        $map[$key] = 'from-cleanup';
        for ($i = 0; $i < 24; $i++) {
            $grown[] = $k = new stdClass;
            $map[$k] = $i;
        }
    }
}
$map[$key] = new WeakMapReenterValue;
$map[$key] = 'replacement';
var_dump($map[$key], isset($map[$other]), count($map));
$alias =& $map[$key];
unset($map[$key]);
$map[$key] = 'new';
$alias = 'old-alias';
var_dump($map[$key], $alias);
