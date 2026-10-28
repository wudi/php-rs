<?php
// streams.c:2043, 2108: with the file wrapper gone, file:// reports the
// missing wrapper, the disabled wrapper, then no suitable wrapper
var_dump(stream_wrapper_unregister("file"));
var_dump(fopen("file://" . __FILE__, "r"));
var_dump(stream_wrapper_restore("file"));
$f = fopen("file://" . __FILE__, "r");
var_dump(is_resource($f));
fclose($f);
