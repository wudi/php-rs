<?php
// max_execution_time: set_time_limit(0) means unlimited and also resets the
// clock, so a script that outlives its old deadline still finishes
// (main.c:OnUpdateTimeout).
set_time_limit(1);
$t = microtime(true);
while (microtime(true) - $t < 0.2);
set_time_limit(0);
var_dump(ini_get('max_execution_time'));
$t = microtime(true);
while (microtime(true) - $t < 1.5);
echo "survived\n";
