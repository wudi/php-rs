<?php
function probeKey($pattern, $s) {
    $hit = preg_match($pattern, $s);
    preg_match($pattern, $s, $m, PREG_OFFSET_CAPTURE);
    $result = preg_replace($pattern, '!', $s, -1, $count);
    return [$hit, $m[0][1] ?? -1, $count, bin2hex($result)];
}

$pattern = '~[\x00\xff]~';
$keys = [''];
foreach ([1, 2, 3, 4, 5, 6, 7, 8, 9, 15, 16, 17, 24, 127, 128, 129] as $len) {
    $base = str_repeat('a', $len);
    $keys[] = $base;
    foreach ([0, min(7, $len - 1), min(8, $len - 1), $len - 1] as $i) {
        $keys[] = substr_replace($base, "\0", $i, 1);
        $keys[] = substr_replace($base, "\xff", $i, 1);
    }
}
for ($pass = 0; $pass < 3; ++$pass) {
    $results = [];
    foreach ($keys as $s) $results[] = probeKey($pattern, $s);
    echo hash('sha256', serialize($results)), "\n";
    $keys = array_reverse($keys);
}
