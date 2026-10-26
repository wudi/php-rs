<?php
// 1: does opendir("") allocate the default context?
var_dump(opendir(""));
var_dump(fopen(__FILE__, "r"));
