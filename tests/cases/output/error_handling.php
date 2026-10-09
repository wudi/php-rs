<?php
$reported = error_reporting(E_ALL);
error_reporting(E_ALL & ~E_NOTICE);
echo error_reporting(), "\n";
$old = set_error_handler(function ($no, $str) {
    echo "handler: [$no] $str\n";
    return true;
});
trigger_error("custom warning", E_USER_WARNING);
trigger_error("custom notice", E_USER_NOTICE);
restore_error_handler();
trigger_error("after restore", E_USER_WARNING);
