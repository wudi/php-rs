<?php
declare(strict_types=1);

function scanBinary(string $s, int $offset, &$matches, &$count): array {
    $pattern = '~(?<upper>A)(x)?~';
    $flags = PREG_OFFSET_CAPTURE | PREG_UNMATCHED_AS_NULL;
    $hit = preg_match($pattern, $s);
    $n = preg_match($pattern, $s, $matches, $flags, $offset);
    $out = preg_replace($pattern, '!', $s, -1, $count);
    return [$hit, $n, bin2hex($out), preg_last_error()];
}

$captures =& $matches;
$changes =& $count;
// Exercise each exact key length and the first length with saved bytes.
foreach (range(0, 9) as $len) {
    $base = str_repeat("\0", $len);
    foreach ([$base, substr_replace($base, 'A', -1, 1), $base] as $s) {
        echo json_encode([scanBinary($s, 0, $matches, $count), $captures, $changes]), "\n";
    }
}

// Flipping bit 29 in the first word and bit 0 in the last cancels
// in the folded key. The original bytes must still decide every hit.
foreach ([16, 24, 32] as $length) {
    $a = str_repeat("\0", $length);
    $a[3] = 'A';
    $a[$length - 8] = 'x';
    $b = $a;
    $b[3] = 'a';
    $b[$length - 8] = 'y';
    for ($i = 0; $i < 100; ++$i) {
        scanBinary($a, 0, $matches, $count);
    }
    foreach ([$b, $a, $a, $b] as $s) {
        foreach ([0, 4, -$length, 0] as $offset) {
            var_dump(scanBinary($s, $offset, $matches, $count), $captures, $changes);
        }
        foreach ([0, 1, -1] as $limit) {
            $out = preg_replace_callback('~[Ay]~', static fn($m) => strtolower($m[0]), $s, $limit, $count);
            var_dump(bin2hex($out), $changes);
        }
    }
}

foreach (["é\0é", "", "\xff\0é", "é\0é"] as $s) {
    foreach ([0, 1, 2, 0] as $offset) {
        var_dump(preg_match('~é~u', $s, $matches, PREG_OFFSET_CAPTURE, $offset), preg_last_error(), $captures);
    }
}
$old = ini_get('pcre.backtrack_limit');
foreach ([$old, '0', $old] as $limit) {
    ini_set('pcre.backtrack_limit', $limit);
    var_dump(preg_match('~(*NO_JIT)^(a+)$~', 'aaaaaaaaaaaa'), preg_last_error());
}
var_dump(@preg_match('~[~', 'bad', $matches), preg_last_error(), $captures);
var_dump(scanBinary($a, 0, $matches, $count), $captures, $changes);
