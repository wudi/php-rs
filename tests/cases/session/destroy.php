<?php
// session_destroy() removes the store and leaves $_SESSION intact
$dir = sys_get_temp_dir() . '/php-rs-session-destroy-' . getmypid();
@mkdir($dir);
ini_set('session.save_path', $dir);
ini_set('session.use_cookies', '0');
session_id('destroycase');
session_start();
$_SESSION['keep'] = 'me';
var_dump(session_destroy());
// the destroyed file is gone from the directory listing
var_dump(scandir($dir));
var_dump($_SESSION);
var_dump(session_status());
@rmdir($dir);
