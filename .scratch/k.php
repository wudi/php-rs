<?php
$d = dir(".");
var_dump($d);
var_dump(fopen(__FILE__, "r"));
var_dump(opendir("."));
var_dump(dir("."));
