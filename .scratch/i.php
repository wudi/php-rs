<?php
$c = stream_context_create();
try { closedir($c); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
$a = opendir(".");
$d = dir(".");
var_dump($a, $d);
var_dump(readdir());
var_dump(rewinddir());
$d2 = dir(".");
var_dump($d2->handle);
var_dump(closedir());
var_dump($a);
var_dump($d->handle);
var_dump($d2->handle);
try { $d->read(); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
try { readdir($d2->handle); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
