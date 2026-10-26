<?php
var_dump(parse_ini_file(__DIR__ . "/nope"));
var_dump(parse_ini_file(__DIR__));
var_dump(parse_ini_file(""));
var_dump(parse_ini_file("data://text/plain,a=1"));
