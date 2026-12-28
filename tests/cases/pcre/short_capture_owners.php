<?php
declare(strict_types=1);

// Empty and one-byte captures use PHP's permanent strings, even on cache
// hits, inside offset pairs, and when an earlier group did not participate.
function captures(string $text): array {
    preg_match('~(a)?(.)(x?)~s', $text, $match, PREG_OFFSET_CAPTURE);
    return $match;
}
for ($i = 0; $i < 96; ++$i) {
    captures("b");
}
foreach (["b", "\0", "\xff", "abx"] as $text) {
    $first = captures($text);
    $first[2][0] .= '!';
    debug_zval_dump(captures($text));
    echo bin2hex($first[2][0]), "\n";
}
debug_zval_dump(preg_split('~(:)~', 'a::b:', -1, PREG_SPLIT_DELIM_CAPTURE));
preg_match_all('~(a)(b)?~', 'a ab', $columns);
debug_zval_dump($columns);

foreach (['~.(?<tail>z)?~u', '~.(*MARK:seen)~u', '~(?=.)|.~u'] as $pattern) {
    $output = preg_replace_callback($pattern, static function (array $match) {
        debug_zval_dump($match[0][0]);
        echo $match[0][1], ' ', $match['MARK'] ?? '-', "\n";
        return strtoupper($match[0][0]);
    }, "aé\0", -1, $count, PREG_OFFSET_CAPTURE);
    var_dump(bin2hex($output), $count);
}

// Writes through one result must separate both kinds of unmatched pairs.
foreach ([0, PREG_UNMATCHED_AS_NULL] as $extra) {
    $flags = PREG_OFFSET_CAPTURE | $extra;
    preg_match_all('~(a)?(b)~', 'bb', $rows, PREG_SET_ORDER | $flags);
    $ref =& $rows[0][1][0];
    $ref = 'changed';
    unset($ref);
    $rows[0][1][1] = 12;
    var_dump($rows[0][1], $rows[1][1]);
    preg_replace_callback('~(a)?(b)~', static function ($match) {
        var_dump($match[1]);
        $match[1][1] = 99;
        return '';
    }, 'bb', -1, $count, $flags);
    preg_match('~(a)?(b)~', 'b', $next, $flags);
    var_dump($next[1]);
}
var_dump(preg_split('~(a)?(:)~', 'x:y', -1, PREG_SPLIT_DELIM_CAPTURE | PREG_SPLIT_OFFSET_CAPTURE));
