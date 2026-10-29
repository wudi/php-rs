<?php
// max_execution_time: a script that finishes inside the limit never sees the
// timer, and set_time_limit() then reports the new value through ini_get()
$t = microtime(true);
$n = 0;
while (microtime(true) - $t < 0.05) {
    $n++;
}
var_dump($n > 0);
var_dump(set_time_limit(2));
var_dump(ini_get('max_execution_time'));
var_dump(set_time_limit(-1));
var_dump(ini_get('max_execution_time'));
var_dump(set_time_limit('3'));
var_dump(ini_get('max_execution_time'));
echo "done\n";
