<?php
declare(strict_types=1);

function searchBytes(string $pattern, string $s, int $offset, &$output): void {
    $n = preg_match($pattern, $s, $output, PREG_OFFSET_CAPTURE, $offset);
    echo json_encode([$n, $output[0][1] ?? null, preg_last_error()]), "\n";
}

$re = '~[AB]\x00~';
$alias =& $matches;
foreach ([0, 1, 3, 4, 7, 8, 9, 12, 15, 16, 17, 23, 24, 25, 127, 128, 129] as $length) {
    $base = str_repeat('.', $length);
    $s = $base;
    if ($length >= 2) {
        $s[intdiv($length - 2, 2)] = 'A';
        $s[intdiv($length - 2, 2) + 1] = "\0";
    }
    foreach ([$s, $base, $s, $s] as $input) {
        preg_match($re, $input);
        searchBytes($re, $input, 0, $matches);
        searchBytes($re, $input, $length, $matches);
        searchBytes($re, $input, 0, $matches);
        echo bin2hex($alias[0][0] ?? ''), ' ', bin2hex(preg_replace($re, "B\0", $input, -1, $count)), ' ', $count, "\n";
    }
}
foreach (["éééé!ééé", "éééé\xffééé", "éééé!ééé"] as $input) {
    foreach ([0, 1, 2, 0] as $offset) {
        searchBytes('~!~u', $input, $offset, $matches);
    }
}
$old = ini_get('pcre.backtrack_limit');
foreach (['100000', '1', '100000'] as $limit) {
    ini_set('pcre.backtrack_limit', $limit);
    searchBytes('~(*NO_JIT)^(a+)+$~', 'aaaaaaaaa!', 0, $matches);
}
ini_set('pcre.backtrack_limit', $old);
