<?php
// a directory stream's ops have no set_option (plain_wrapper.c:1104), so
// flock() is a silent false; wouldblock is reset to 0 before every attempt
// (file.c:197), and -1 is LOCK_UN after `& PHP_LOCK_UN` (file.c:191)
$d = sys_get_temp_dir() . "/fsprobe_flock_" . getmypid();
@mkdir($d);
$h = opendir($d);
var_dump(flock($h, LOCK_SH | LOCK_NB), flock($h, LOCK_UN));
closedir($h);
rmdir($d);
$f = fopen(__FILE__, "r");
$would = 7;
var_dump(flock($f, LOCK_SH | LOCK_NB, $would), $would);
var_dump(flock($f, LOCK_UN, $would), $would);
var_dump(flock($f, -1));
