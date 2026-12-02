<?php
function inspect_key($table, $key) {
    var_dump($table[$key] ?? null, isset($table[$key]), array_key_exists($key, $table));
}

$table = [str_repeat('q', 48) => 1, 'Z' . str_repeat('q', 47) => 2];
$key = str_repeat('q', 48);
inspect_key($table, $key);
$key[0] = 'Z';
inspect_key($table, $key);
$shared = $key;
$key[0] = 'q';
inspect_key($table, $key);
inspect_key($table, $shared);
$key .= "\0";
$table[$key] = null;
inspect_key($table, $key);
inspect_key($table, substr($key, 0, -1));

$prefix = str_repeat("x\0", 16);
for ($i = 0; $i < 128; ++$i) {
    $table[$prefix . $i] = $i;
}
unset($table[$prefix . 0], $table[$prefix . 127]);
inspect_key($table, $prefix . 0);
inspect_key($table, $prefix . 126);
inspect_key($table, $prefix . 127);
inspect_key([1 => null], '1');
inspect_key([1 => null], '01');
