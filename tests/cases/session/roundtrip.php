<?php
// start, write, close, then reopen the same id from the same save_path
$dir = sys_get_temp_dir() . '/php-rs-session-' . getmypid();
@mkdir($dir);
ini_set('session.save_path', $dir);
ini_set('session.use_cookies', '0');
session_start();
$id = session_id();
$_SESSION['n'] = 42;
$_SESSION['s'] = 'text';
$_SESSION['arr'] = [1, 2, 3];
echo session_encode(), "\n";
var_dump(session_write_close());
var_dump(session_status());

session_id($id);
session_start();
var_dump($_SESSION);
var_dump(session_destroy());
var_dump(session_status());
@unlink($dir . '/sess_' . $id);
@rmdir($dir);
