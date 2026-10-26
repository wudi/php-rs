<?php
var_dump(get_resources());
scandir(".", 0, null);
var_dump(get_resources());
var_dump(get_resources());
var_dump(opendir(".", null));
var_dump(get_resources());
$c = stream_context_create();
var_dump($c);
var_dump(get_resources());
