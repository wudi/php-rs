<?php
// Exercise both signed and string first keys, including numeric strings.
foreach ([-4, 99, '00', "a\0b", '42'] as $key) {
    $value = 10;
    $map = [];
    $map[$key] =& $value;
    $map[] = 'tail';
    foreach (['a', 'i', 'q', 'y'] as $name) $map[$name] = [$name];
    next($map);
    $before = $map;
    unset($map['i']);
    $map['q'][] = 'copy';
    $map['i'] = 'again';
    $map['z'] = 'grow';
    $map[$key]++;
    var_dump(key($map), key($before), $value, $before[$key], $before['q'], $map);
    unset($value);
}

// A separated empty table retains the previous append index.
$table = [];
$table[12] = 'gone';
unset($table[12]);
$empty = $table;
$table['first'] = 'one';
$table[] = 'two';
$empty[] = 'three';
var_dump($table, $empty);
