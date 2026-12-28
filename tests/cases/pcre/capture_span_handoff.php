<?php
declare(strict_types=1);

function alternateSearches(string $rx, string $s, &$matches, &$count): array {
    $flags = PREG_OFFSET_CAPTURE | PREG_UNMATCHED_AS_NULL;
    $first = preg_match($rx, $s, $matches, $flags);
    $before = $matches;
    $changed = preg_replace($rx, "X\0", $s, -1, $count);
    $again = preg_match($rx, $s, $matches, $flags);
    return [$first, $before, $changed, $again, preg_last_error()];
}

$alias =& $matches;
$total =& $count;
for ($i = 0; $i < 120; ++$i) {
    alternateSearches('~[ab]~', 'a:b:a', $matches, $count);
}
foreach ([
    ['~[ab]~', "a:b:a"],
    ['~[ab]~', "a:b:a:b:a"],
    ['~[a\x00\xff]~', "\0a\xffa"],
    ['~[éβ]~u', "é\0βé"],
    ['~a(?<tail>b)?~', 'a:ab'],
    ['~a|b(*MARK:second)~', 'a:b'],
    ['~(?=a)|a~', 'aa'],
    ['~a*~', ''],
    ['~.~u', "\xff"],
] as [$rx, $s]) {
    for ($i = 0; $i < 2; ++$i) {
        var_dump(alternateSearches($rx, $s, $matches, $count), $alias, $total);
    }
    // Mutating a retained pair must not affect the next capture or a nested search.
    $seen = [];
    $callback = static function ($m) use (&$seen, $rx, $s) {
        $seen[] = $m;
        $m[0][0] = 'changed';
        preg_match($rx, $s, $inner, PREG_OFFSET_CAPTURE);
        return $inner[0][0];
    };
    foreach ([0, 1, -1] as $limit) {
        var_dump(preg_replace_callback($rx, $callback, $s, $limit, $count, PREG_OFFSET_CAPTURE), $total, $seen, preg_last_error());
    }
}
foreach ([0, 1, 2, -2, 4] as $offset) {
    var_dump(preg_match('~é~u', 'éé', $matches, PREG_OFFSET_CAPTURE, $offset), $alias, preg_last_error());
}
var_dump(@preg_match('~[~', 'a', $matches), preg_last_error());
$rx = '~(*NO_JIT)[ab]+~';
foreach (['pcre.backtrack_limit', 'pcre.recursion_limit'] as $key) {
    $old = ini_get($key);
    foreach ([$old, '0', $old] as $limit) {
        ini_set($key, $limit);
        var_dump(alternateSearches($rx, 'a:bb', $matches, $count), $alias, $total);
    }
    ini_restore($key);
}

// Start a limited transform with cached captures. The next full replacement
// still has to find the rest of the run, including the last binary byte.
$upper = static fn(array $m): string => strtoupper($m[0]);
$rx = '~[ab\x00]~';
foreach (["a:b\0", 'b:a:b:a', 'a:b:a:b:a'] as $s) {
    foreach ([1, -1, 2] as $limit) {
        preg_match($rx, $s, $matches, PREG_OFFSET_CAPTURE);
        $out = preg_replace_callback($rx, $upper, $s, $limit, $count);
        var_dump(bin2hex($out), $total, $alias);
        var_dump(preg_match_all($rx, $s, $matches, PREG_SET_ORDER | PREG_OFFSET_CAPTURE), $alias);
    }
}
