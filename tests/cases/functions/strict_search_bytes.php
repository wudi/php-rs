<?php
function locateBytes($needle, $table) {
    return [in_array($needle, $table, true), array_search($needle, $table, true)];
}

$long = str_repeat("a\0", 80);
$prefix = substr($long, 0, -1);
$live = $prefix . 'x';
$dense = ["", "\0", "\xff", $long, &$live, false, 0];
$sparse = $dense;
unset($sparse[0], $sparse[3]);
$mixed = ['first' => &$live, 'second' => $long, 'zero' => "\0", 3 => ''];
for ($i = 0; $i < 150; ++$i) {
    $match = locateBytes($prefix . "\0", $dense);
    $miss = locateBytes($prefix . 'y', $dense);
}
var_dump($match, $miss);
foreach ([$prefix . 'x', $long, "\0", 0] as $live) {
    foreach ([$dense, $sparse, $mixed] as $table) {
        foreach (['', "\0", "\xff", "\xfe", '0', $long, $prefix . 'x', $prefix . 'y'] as $needle) {
            [$found, $key] = locateBytes($needle, $table);
            echo $found ? "[$key]" : '-';
        }
        echo "\n";
    }
}
