<?php
// ini_get_all() (basic_functions.c:1914): details vs plain values, the
// per-module filter and the warning for an unknown extension.
$all = ini_get_all('pcre');
var_dump(array_keys($all));
var_dump($all['pcre.backtrack_limit']);
var_dump(ini_get_all('pcre', false));
var_dump(ini_get_all('nosuchextension'));
var_dump(ini_get_all(''));
