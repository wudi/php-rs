<?php
error_reporting(E_ALL);
var_dump(opendir(""));
var_dump(dir(""));
var_dump(scandir("", 0, null));
var_dump(opendir("", null));
