<?php
declare(strict_types=1);

function probe(string $regex, string $subject) {
    return preg_match($regex, $subject);
}

// Equal lengths and identical middle bytes must still compare the whole pattern.
$patterns = ['~(a).~s', '~(b).~s', '~(c).~s'];
foreach (["a\0b", "b\xffa", "c\nc", ''] as $s) {
    for ($i = 0; $i < 80; ++$i) {
        $results = [probe($patterns[0], $s), probe($patterns[1], $s)];
    }
    var_dump($results);
    foreach ([2, 0, 1, 2] as $i) {
        var_dump(probe($patterns[$i], $s));
        $alias =& $matches;
        var_dump(preg_match($patterns[$i], $s, $matches, PREG_OFFSET_CAPTURE), $alias);
        var_dump(bin2hex(preg_replace($patterns[$i], '!', $s, 1, $count)), $count);
    }
}

// Predicates, capture requests and replacement misses share the first search.
foreach (["π\0β", "\xff", "π\0β"] as $s) {
    var_dump(probe('~(?=π)|β~u', $s), preg_last_error());
    var_dump(preg_match('~(?=π)|β~u', $s, $m, PREG_OFFSET_CAPTURE), $m, preg_last_error());
}
$old = ini_get('pcre.backtrack_limit');
foreach ([$old, '0', $old] as $limit) {
    ini_set('pcre.backtrack_limit', $limit);
    foreach (['~(*NO_JIT)^(a+)$~', '~(*NO_JIT)^(b+)$~'] as $pattern) {
        var_dump(probe($pattern, 'aaa'), preg_last_error());
    }
}
