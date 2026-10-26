<?php
var_dump(opendir(""));
var_dump(dir(""));
var_dump(opendir(null));
var_dump(opendir(__DIR__ . "/nope"));
var_dump(opendir(__FILE__));
var_dump(opendir("zzz://x"));
var_dump(opendir("data://text/plain,a=1"));
var_dump(dir(__DIR__ . "/nope"));
var_dump(dir(__FILE__));
