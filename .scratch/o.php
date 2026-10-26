<?php
$a = opendir(".");
unset($a);
var_dump(fopen(__FILE__, "r"));
var_dump(readdir());
