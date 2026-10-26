<?php
$f = fopen(__FILE__, "r");
$d = opendir(__DIR__);
var_dump(readdir($f));
var_dump(rewinddir($f));
var_dump(closedir($f));
fclose($f);
var_dump(readdir($f));
var_dump(readdir($d));
fclose($d);
var_dump(readdir($d));
var_dump(readdir());
var_dump(readdir(null));
var_dump(closedir());
var_dump(rewinddir());
var_dump(readdir(1));
