<?php
var_dump(scandir(__DIR__ . "/nope"));
var_dump(scandir(__FILE__));
var_dump(scandir(""));
var_dump(scandir(null));
var_dump(scandir("zzz://x"));
var_dump(scandir("data://text/plain,a=1"));
var_dump(scandir(__DIR__, 5));
var_dump(opendir(""));
var_dump(dir(""));
var_dump(opendir(null));
