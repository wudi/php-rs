<?php
$c = stream_context_create();
foreach (["readdir", "rewinddir", "closedir"] as $f) {
    try { $f($c); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
}
$fp = fopen(__FILE__, "r");
foreach (["readdir", "rewinddir", "closedir"] as $f) {
    try { $f($fp); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
}
$d = dir(__FILE__);
var_dump($d);
