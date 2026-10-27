<?php
$dir = sys_get_temp_dir() . "/phprs_elog_" . getmypid();
$log = "$dir/log.txt";
@mkdir($dir);
ini_set("error_log", $log);
ini_set("log_errors", "1");
echo $undef;
var_dump(error_log("direct", 3, "$dir/plain.txt"));
var_dump(file_get_contents("$dir/plain.txt"));
// the timestamp is the only nondeterministic part
echo preg_replace('/^\[[^\]]*\] /m', '[STAMP] ', file_get_contents($log));
unlink($log);
unlink("$dir/plain.txt");
rmdir($dir);
