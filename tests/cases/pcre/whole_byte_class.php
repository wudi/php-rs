<?php
function validateBytes($pattern, $value) {
    return preg_match($pattern, $value);
}

foreach ([
    '~^[a-z0-9]+$~D', '~\A[^\x00-\x1f]*\z~', '~^[\x00\xffab]*$~D',
    '~^[a-b]+$~', '~^[a-b]+$~Dm', '~^[a-b]+$~Du',
    '~^[a]+[b]+$~D', '~^[a]+$|^[b]+$~D', '~^[[:digit:]]+$~D',
] as $pattern) {
    for ($i = 0; $i < 120; ++$i) {
        validateBytes($pattern, ['ab', '01', "a\n", "\x00\xff"][$i % 4]);
    }
    foreach (['', 'ba', 'aa', 'bb', 'a0', '10', "\na", "a\n", "\xff\0", "\0a", "b\xff",
              str_repeat('a', 63), str_repeat('b', 63), str_repeat('a', 64)] as $value) {
        var_dump(validateBytes($pattern, $value), preg_last_error());
    }
    var_dump(preg_match($pattern, 'ba', $matches, PREG_OFFSET_CAPTURE), $matches);
}

$pattern = '~\A[abc]+\z~';
foreach ([1000000, 0, 1, 1000000] as $limit) {
    ini_set('pcre.backtrack_limit', $limit);
    foreach (['abc', 'bca', 'cab', 'bac', 'bad'] as $s) {
        var_dump(validateBytes($pattern, $s), preg_last_error());
    }
}

// Capturing matches stop before the nonempty retry. Predicate matches
// must still report a limit error from that retry, even after a cache hit.
foreach (['~^[^abc]*$~D', '~(?=a)~', '~a*~'] as $pattern) {
    foreach ([1000000, 1, 2, 0, 1000000] as $limit) {
        ini_set('pcre.backtrack_limit', $limit);
        foreach (['', 'a', 'b'] as $s) {
            var_dump(preg_match($pattern, $s, $m), $m, preg_last_error());
            var_dump(validateBytes($pattern, $s), preg_last_error());
            var_dump(validateBytes($pattern, $s), preg_last_error());
        }
    }
}

// Keep the prefix, middle and suffix identical while varying interior bytes.
foreach (range(1, 3) as $pass) {
    foreach (['A', 'B', "\0", 'C', 'A'] as $byte) {
        $subject = str_repeat('.', 10) . $byte . str_repeat('.', 36);
        var_dump(preg_replace_callback('~[A-C]~', fn($m) => strtolower($m[0]), $subject));
        var_dump(preg_match('~([AB])~', $subject, $m, PREG_OFFSET_CAPTURE), $m);
    }
}
