<?php
declare(strict_types=1);

function predicate(string $pattern, string $text): string {
    $rc = preg_match($pattern, $text);
    return ($rc === false ? 'E' : (string)$rc) . preg_last_error();
}

$re = '~\A[ab\x00\xff]+\z~';
for ($i = 0; $i < 120; ++$i) {
    predicate($re, str_repeat('a', 31));
}

// Warm the alphabet, then change each byte individually. Lengths just
// above a block boundary revisit almost the entire previous block.
foreach ([16, 17, 23, 31, 32, 33, 47, 48, 49, 63, 64] as $n) {
    $text = str_repeat('a', $n);
    $log = predicate($re, $text) . predicate($re, str_repeat('b', $n));
    $log .= predicate($re, str_repeat("\xff", $n)) . predicate($re, str_repeat("\0", $n));
    for ($i = 0; $i < $n; ++$i) {
        foreach (["\xff", '!', 'b', "\0", "\x80", 'a'] as $c) {
            $text[$i] = $c;
            $log .= predicate($re, $text);
        }
    }
    // A valid change to an early block must not mask a later failure.
    $text[0] = $text[15] = 'b';
    $text[$n - 1] = '!';
    $log .= predicate($re, $text);
    $text[$n - 1] = 'a';
    $log .= predicate($re, $text) . predicate($re, $text);
    echo $n, ' ', $log, "\n";
}

foreach (['1000000', '0', '1000000'] as $limit) {
    ini_set('pcre.backtrack_limit', $limit);
    foreach (['', 'a', "\xff", str_repeat('a', 33), str_repeat('b', 33)] as $s) {
        echo predicate($re, $s), predicate('~.~u', $s), predicate('~.~u', $s), "\n";
        var_dump(preg_match_all($re, $s, $m, PREG_SET_ORDER | PREG_OFFSET_CAPTURE), $m);
    }
}
ini_restore('pcre.backtrack_limit');
