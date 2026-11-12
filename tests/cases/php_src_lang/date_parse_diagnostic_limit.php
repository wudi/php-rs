<?php
// requires: date
ini_set('memory_limit', '64M');
$result = date_parse(str_repeat("\x01", 4 * 1024 * 1024));
var_dump(count($result['errors']));
