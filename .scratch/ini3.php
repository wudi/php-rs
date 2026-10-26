<?php
var_dump(parse_ini_file(__DIR__));
var_dump(parse_ini_file("data://text/plain,a=1"));
var_dump(parse_ini_file("php://memory"));
var_dump(parse_ini_file("zzz://x"));
var_dump(parse_ini_file(__FILE__ . ".ini"));
