<?php
// URL codecs allocate independently. Unchanged trims share the original.
$s = str_repeat('abc-123', 3);
foreach (['urlencode', 'rawurlencode', 'urldecode', 'rawurldecode', 'trim', 'ltrim', 'rtrim'] as $fn) {
    $copy = $fn($s);
    debug_zval_dump($s, $copy);
    $copy[0] = '!';
    var_dump($s[0], $copy[0]);
}
foreach (['', '.', 'a..z', "\0", 'ab', 'z..a'] as $mask) {
    var_dump(trim(string: "a.b\0", characters: $mask), ltrim('a.b', $mask), rtrim('a.b', $mask));
}
foreach ([0, 7, 8, 16, 127, 128, 129, 513] as $size) {
    $run = str_repeat('a', $size);
    $input = $run . "%G%+%25%2b" . $run . "%%00%ff~ +/%2";
    var_dump(bin2hex(urldecode($input)), bin2hex(rawurldecode($input)),
             urlencode($input), rawurlencode($input));
}
foreach (["http://u\t:p@host:0042/a\0?b\n#c", '//[::1]:+80/x', 'h:65535/', 'x://h:8foo/?#', 'x://h:65536'] as $url) {
    var_dump(parse_url($url), parse_url($url, PHP_URL_PORT), parse_url($url, PHP_URL_QUERY));
}
foreach (["\0", '&', '::'] as $sep) {
    $input = implode($sep, ['', 'ab', '', 'c', 'd', 'ef', '', 'g', 'hi', '']);
    foreach ([-2, 0, 1, 2, 3, 7, 8, 9, PHP_INT_MAX] as $limit) {
        $pieces = explode($sep, $input, $limit);
        $other = $pieces;
        $other[0] = 'changed';
        var_dump($pieces, count($other), implode($sep, $pieces) === $input);
    }
}
