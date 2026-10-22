<?php
var_dump(stream_is_local("php://memory"));
var_dump(stream_is_local("file:///tmp/x"));
var_dump(stream_is_local("/tmp/x"));
var_dump(stream_is_local("http://example.com"));
$m = fopen("php://memory", "r");
var_dump(stream_is_local($m));
fclose($m);
