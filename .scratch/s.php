<?php
$d = dir(".");
var_dump(stream_context_get_default());
var_dump(fopen(__FILE__, "r"));
$d2 = opendir(".");
var_dump(stream_context_get_default());
var_dump(fopen(__FILE__, "r"));
