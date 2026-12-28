<?php
declare(strict_types=1);

function inspectMatches(string $pattern, string $subject, int $flags, int $start): array {
    $result = preg_match($pattern, $subject, $matches, $flags, $start);
    return [$result, $matches, preg_last_error()];
}

function transformMatches(string $pattern, string $subject, int $limit): array {
    $out = preg_replace_callback($pattern, static fn(array $m): string => rawurlencode($m[0]), $subject, $limit, $count);
    return [$out === null ? null : bin2hex($out), $count, preg_last_error()];
}

$pattern = '~(?<prefix>a)?(?<body>[:!]+)(b)?~';
$flags = PREG_OFFSET_CAPTURE | PREG_UNMATCHED_AS_NULL;
for ($i = 0; $i < 120; ++$i) {
    inspectMatches($pattern, 'a::', $flags, 0);
    transformMatches('~[:!]+~', 'a::', -1);
}

// Vary interior bytes independently while keeping both ends identical.
foreach ([9, 16, 17, 24, 25, 32, 39, 40, 41, 63, 64, 65, 128, 129] as $n) {
    $log = [];
    foreach ([0, 1, 2, 3, 4, 5, 1, 0] as $k) {
        $s = str_repeat('.', $n);
        $at = min(14, $n - 4);
        $s[$at] = "a.\0ab!"[$k];
        $s[$at + 1] = ".:!.!:"[$k];
        $s[$n - 2] = $k % 2 ? ':' : '.';
        $log[] = preg_match('~^[a-z.!:]+$~D', $s);
        $log[] = inspectMatches($pattern, $s, 0, 0);
        $log[] = inspectMatches($pattern, $s, $flags, 0);
        $log[] = inspectMatches($pattern, $s, $flags, $at + 1);
        foreach ([-1, 1, 0, 2] as $limit) {
            $log[] = transformMatches('~[:!]+~', $s, $limit);
        }
    }
    echo $n, ' ', crc32(serialize($log)), "\n";
}

foreach (['~(?=é)|é~u', '~.*?~u', '~(*NO_JIT)a+~'] as $re) {
    foreach (['1000000', '0', '1000000'] as $limit) {
        ini_set('pcre.backtrack_limit', $limit);
        foreach (['', 'éaa', "a\xff", 'éaa'] as $s) {
            var_dump(preg_match($re, $s), preg_last_error(), inspectMatches($re, $s, $flags, 0));
            var_dump(transformMatches($re, $s, -1));
        }
    }
}
ini_restore('pcre.backtrack_limit');

// A byte-class proof must not survive a wrap of the short search epoch
// under a different backtracking limit.
ini_set('pcre.jit', '0');
$letters = '~^[a-f]+$~D';
for ($i = 0; $i < 120; ++$i) {
    preg_match($letters, 'abcdefabcdef');
}
for ($i = 1; $i <= 255; ++$i) {
    ini_set('pcre.backtrack_limit', (string)(100 + $i));
    preg_match('~q~', 'q');
}
ini_set('pcre.backtrack_limit', '0');
var_dump(preg_match($letters, 'abcdefabcdef'), preg_last_error());
ini_restore('pcre.backtrack_limit');
var_dump(preg_match($letters, 'fedcbafedcba'), preg_last_error());
ini_restore('pcre.jit');
