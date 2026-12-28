<?php
declare(strict_types=1);

// Change one byte at every position, including the overlapping words and
// the first and last bytes stored outside the short match entry.
function scanWords(string $subject, &$matches): array {
    $pattern = '~(?<byte>[\x00\xff])~';
    $hit = preg_match($pattern, $subject);
    $n = preg_match($pattern, $subject, $matches, PREG_OFFSET_CAPTURE);
    $out = preg_replace($pattern, '!', $subject, -1, $count);
    return [$hit, $n, $matches['byte'] ?? null, $count, $out];
}
$alias =& $matches;
foreach ([16, 17, 20, 23, 24, 25, 27, 31, 32, 33, 63, 127, 128, 129] as $len) {
    $base = str_repeat('.', $len);
    $results = [];
    for ($i = 0; $i < $len; ++$i) {
        $subject = $base;
        $subject[$i] = $i % 2 ? "\0" : "\xff";
        foreach ([$subject, $base, $subject] as $s) {
            $results[] = scanWords($s, $matches);
            $results[] = $alias[0][1] ?? -1;
        }
    }
    echo $len, ' ', hash('sha256', serialize($results)), "\n";
}

$valid = str_repeat("é", 12) . 'x';
$broken = $valid;
$broken[16] = "\xff";
foreach ([$valid, $broken, $valid] as $s) {
    foreach ([0, 1, 16, 24] as $offset) {
        var_dump(preg_match('~x~u', $s, $matches, PREG_OFFSET_CAPTURE, $offset), preg_last_error(), $alias);
    }
}
$old = ini_get('pcre.backtrack_limit');
foreach ([100000, 1, 100000] as $limit) {
    ini_set('pcre.backtrack_limit', (string) $limit);
    $s = str_repeat('a', 25);
    var_dump(preg_match('~(*NO_JIT)^(a+)$~', $s), preg_last_error());
}
ini_set('pcre.backtrack_limit', $old);
