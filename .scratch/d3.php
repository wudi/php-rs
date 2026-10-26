<?php
try { var_dump(readdir(null)); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
$d = opendir(__DIR__);
var_dump(readdir(null));
var_dump(readdir());
var_dump(rewinddir(null));
var_dump(rewinddir());
var_dump(closedir(null));
var_dump(readdir(null));
var_dump(closedir());
$d2 = opendir(__DIR__);
$d3 = opendir(__DIR__);
var_dump(closedir($d2));
var_dump(readdir());
var_dump(closedir());
var_dump(readdir());
