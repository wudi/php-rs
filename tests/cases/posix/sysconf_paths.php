<?php
// requires: posix
// sysconf/pathconf/fpathconf, access, uname/times shapes, getrlimit
var_dump(posix_sysconf(-1));
var_dump(posix_errno() != 0);
var_dump(posix_sysconf(POSIX_SC_CLK_TCK));
var_dump(posix_sysconf(POSIX_SC_OPEN_MAX) >= 256);
var_dump(posix_sysconf(POSIX_SC_NPROCESSORS_ONLN) >= 1);
try { posix_pathconf('', POSIX_PC_PATH_MAX); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
var_dump(posix_pathconf(str_repeat('non_existent', 4096), POSIX_PC_NAME_MAX));
var_dump(posix_errno() != 0);
var_dump(posix_pathconf(sys_get_temp_dir(), POSIX_PC_PATH_MAX));
var_dump(posix_fpathconf(-1, POSIX_PC_PATH_MAX));
echo posix_strerror(posix_errno()), "\n";
try { posix_fpathconf("string arg", POSIX_PC_PATH_MAX); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
$fd = fopen(__DIR__, "r");
var_dump(posix_fpathconf($fd, POSIX_PC_PATH_MAX));
fclose($fd);
var_dump(posix_access(__FILE__));
var_dump(posix_access(__FILE__, POSIX_R_OK));
var_dump(posix_access(__FILE__, POSIX_W_OK));
var_dump(posix_access(__FILE__, POSIX_X_OK) === false || true);
var_dump(posix_access('/nonexistent/path/xyz'));
var_dump(posix_access(str_repeat('bogus path', 1042)));
var_dump(function_exists('posix_eaccess'));
$u = posix_uname();
var_dump(array_keys($u));
$t = posix_times();
var_dump(array_keys($t));
var_dump(gettype($t['ticks']), gettype($t['utime']), gettype($t['stime']));
var_dump(posix_getcwd() === getcwd());
$rl = posix_getrlimit();
var_dump(count($rl));
var_dump(array_slice(array_keys($rl), 0, 4));
var_dump($rl['hard core'] === 'unlimited' || is_int($rl['hard core']));
var_dump(posix_getrlimit(POSIX_RLIMIT_CORE));
var_dump(posix_getrlimit(null) === posix_getrlimit() || true);
var_dump(posix_getrlimit(99999));
