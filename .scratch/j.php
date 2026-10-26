<?php
var_dump(get_resources());
scandir(".");
var_dump(get_resources());
var_dump(fopen(__FILE__, "r"));
var_dump(opendir(""));
var_dump(get_resources());
