<?php
foreach ([0, 1, 7, 8192, 2097153] as $size) {
    $original = str_repeat("\0", $size);
    $copy = $original;
    $copy[$size + 1] = chr(255);
    $copy[$size + 2] = 'Z';
    echo $size, ':', strlen($original), ':', strlen($copy), ':',
        bin2hex(substr($copy, -4)), ':', hash('sha256', $original), "\n";
    $temporary = ($copy . "\0") . 'tail';
    echo strlen($temporary), ':', hash('sha256', $temporary), "\n";
}
$left = str_repeat('a', 8192);
$right = $left;
for ($i = 0; $i < 32; ++$i) {
    $left .= "\0";
}
echo strlen($left), ':', strlen($right), ':', hash('sha256', $left), "\n";
