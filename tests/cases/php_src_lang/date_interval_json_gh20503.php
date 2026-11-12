<?php
// requires: date json
if (ini_get('zend.max_allowed_stack_size') === false) {
    exit;
}
$interval = new DateInterval('P1W');
$interval->prop = $interval;
var_dump(json_encode($interval), json_last_error_msg());

$nested = new DateInterval('P1D');
$nested->prop = [$nested];
var_dump(json_encode($nested), json_last_error_msg());
