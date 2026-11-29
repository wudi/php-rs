<?php
$length = 4 * 1024 * 1024;
$payload = 's:' . $length . ':"' . str_repeat('x', $length) . '";';
ini_set('memory_limit', '10M');
var_dump(strlen(unserialize($payload)));
