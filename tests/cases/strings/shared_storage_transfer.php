<?php
function storage_bytes() { return "a\0" . chr(255) . 'z'; }
$value = storage_bytes();
$alias = $value;
$value[8] = 'Q';
echo bin2hex($value), ':', bin2hex($alias), "\n";
$large = str_repeat('x', 8192);
$shared = $large;
$large .= "\0tail";
echo strlen($large), ':', hash('sha256', $large), "\n";
foreach ([0, 1, 31, 8191] as $offset) {
    $copy = $shared;
    $copy[$offset] = 'Z';
    echo hash('sha256', $copy), "\n";
}
echo hash('sha256', $shared), "\n";
$temporary = (str_repeat('c', 4096) . "\0") . str_repeat('d', 4096);
echo strlen($temporary), ':', hash('sha256', $temporary), "\n";
define('STORAGE_LEFT', $alias);
define('STORAGE_RIGHT', STORAGE_LEFT);
function storage_constants() { return STORAGE_LEFT . STORAGE_RIGHT; }
echo bin2hex(storage_constants()), "\n";
$queue = [];
for ($i = 0; $i < 16; ++$i) { $queue[] = substr('P' . storage_bytes() . $i, 1); }
echo implode('|', array_map('bin2hex', $queue)), "\n";
