<?php
declare(strict_types=1);

function searchWords(string $re, string $text, int $start): array {
    $flags = PREG_UNMATCHED_AS_NULL | PREG_OFFSET_CAPTURE;
    $rc = preg_match($re, $text, $m, $flags, $start);
    return [$rc, $m, preg_last_error(), bin2hex(preg_replace($re, '!', $text) ?? '')];
}

$re = '~(?<letter>A)(B)?~';
foreach ([...range(8, 25), 32, 40, 128] as $len) {
    $plain = str_repeat('.', $len);
    $a = $b = $plain;
    $a[0] = 'A';
    $b[0] = '@';
    // Compensating bit changes in distinct words produce equal probe
    // keys. The full subject still distinguishes a capture from a miss.
    if ($len === 16) {
        $b[12] = chr(ord($b[12]) ^ 8);
    } elseif ($len === 24) {
        $b[10] = chr(ord($b[10]) ^ 32);
    } elseif ($len >= 32) {
        // Differences between the sampled words also need verification.
        $a = $b = $plain;
        $a[8] = 'A';
        $b[$len - 9] = 'A';
    }
    $middle = $plain;
    $middle[intdiv($len, 2)] = 'A';
    foreach ([$a, $b, $middle, $plain, $b, $a] as $text) {
        echo json_encode(searchWords($re, $text, 0)), "\n";
        echo json_encode(searchWords($re, $text, 1)), "\n";
    }
}
foreach (["ééééA", "éééé\xff", "ééééA"] as $text) {
    foreach ([0, 1, 2] as $start) {
        var_dump(searchWords('~A~u', $text, $start));
    }
}
