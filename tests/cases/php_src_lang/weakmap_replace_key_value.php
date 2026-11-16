<?php
$map = new WeakMap();
$key = new stdClass();
$other = new stdClass();
$map[$other] = 1;
$map[$key] = [$other];
unset($other);
$map[$key] = 2;
var_dump(count($map), $map[$key]);

$other = new stdClass();
$map[$other] = 3;
$map[$key] = [$other];
unset($other);
unset($map[$key]);
var_dump(count($map));
