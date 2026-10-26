<?php
$d = opendir(".");
var_dump($d);
$f = fopen(__FILE__, "r");
var_dump($f);
var_dump(readdir($f));
