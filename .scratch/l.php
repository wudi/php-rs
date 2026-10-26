<?php
$a = opendir(".");
var_dump($a);
$b = opendir(".");
var_dump($a);
var_dump($b);
var_dump(readdir());
var_dump(readdir($a));
var_dump(closedir($b));
var_dump(readdir());
$c = dir(".");
var_dump(readdir());
var_dump(readdir($c->handle));
var_dump($c->handle);
