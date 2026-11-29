<?php
$length = 4 * 1024 * 1024;
$payload = 'O:' . $length . ':"' . str_repeat('A', $length) . '":0:{}';
ini_set('memory_limit', '14M');
$value = unserialize($payload);
var_dump(gettype($value));
