<?php
// A cached first search must still build each callback's own captures.
function applyMatches($pattern, $subject, $flags, &$count, &$seen) {
    return preg_replace_callback($pattern, static function ($row) use (&$seen, $pattern, $subject) {
        $seen[] = $row;
        preg_match($pattern, $subject, $inner, PREG_OFFSET_CAPTURE);
        $row[0] = 'changed';
        return (string) count($seen);
    }, $subject, -1, $count, $flags);
}

$alias =& $count;
foreach ([
    ['~(?<a>a)?(b)(c)?~', 'b abc'],
    ['~(?=x)|x~', 'xx'],
    ['~a|b(*MARK:second)~', 'ab'],
    ['~a(*MARK:first)|b~', 'ab'],
    ['~(?<bin>.)(\x00)~s', "z\0x\0"],
    ['~(*NO_JIT)(.)~u', 'éx'],
    ['~(*NO_JIT)(.)~u', "\xff"],
    ['~(a)(b)(c)(d)~', 'abcd'],
    ['~z~', 'abc'],
] as [$re, $text]) {
    foreach ([0, PREG_OFFSET_CAPTURE | PREG_UNMATCHED_AS_NULL, 0] as $flags) {
        $seen = [];
        $count = 77;
        preg_match($re, $text, $warm);
        var_dump(applyMatches($re, $text, $flags, $count, $seen), $alias, $seen, preg_last_error());
        var_dump(preg_replace($re, '[$0:$1]', $text, 1));
        foreach ([PREG_SET_ORDER, PREG_PATTERN_ORDER] as $order) {
            var_dump(preg_match_all($re, $text, $all, $order | $flags), $all);
        }
    }
}
$re = '~(*NO_JIT)^(a+)+$~';
$old = ini_get('pcre.backtrack_limit');
foreach ([100000, 1, 100000] as $limit) {
    ini_set('pcre.backtrack_limit', $limit);
    $seen = [];
    var_dump(applyMatches($re, 'aaaa', 0, $count, $seen), $alias, $seen, preg_last_error());
}
ini_set('pcre.backtrack_limit', $old);
