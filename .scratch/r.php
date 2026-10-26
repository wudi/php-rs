<?php
scandir(".");
var_dump(stream_context_get_default());
var_dump(get_resources());
var_dump(fopen(__FILE__, "r"));
var_dump(opendir("."));
var_dump(fopen(__FILE__, "r"));
