<?php
// A colon before the first delimiter can still trigger the port parser.
foreach ([
    '', '/', '?#', '/?#', '/a:80/', '/a:65536', '/a:b?c:80', '/x?u=https://h/#a?b',
    "x\0y/\x7f?\n#\t", "https://u\0:p\r@ho\x7fst:80/a\tb?\0#\n",
    '//host?', '//a:b:c@host:0/#', '//a@b@host:1x', 'https://[::1]:443/path',
    'http://[::1]', 'http://host:99999/', 'http://:80', 'http://',
    'FiLe:///c:/dir', 'FILE:///tmp', 'file://host/path', 'scheme:', ':', ':80',
] as $url) {
    $parts = parse_url($url);
    var_dump($parts);
    foreach (range(-2, 8) as $id) {
        try {
            var_dump(parse_url($url, $id));
        } catch (ValueError $error) {
            echo $error->getMessage(), "\n";
        }
    }
}
foreach (['', '/?#', 'https://u:p@h:1/p?q#f'] as $url) {
    $parts = parse_url($url);
    debug_zval_dump($parts, array_keys($parts));
    $copy = $parts;
    $copy['path'] .= 'changed';
    var_dump($parts, $copy);
}
$path = '/' . str_repeat('a', 12);
$value = parse_url($path, PHP_URL_PATH);
debug_zval_dump($path, $value);
debug_zval_dump(parse_url('/?#', PHP_URL_QUERY), parse_url('/?#', PHP_URL_FRAGMENT));

// The active locale can classify a high byte as a scheme letter.
$original = setlocale(LC_CTYPE, 0);
foreach ([$original, 'C'] as $locale) {
    setlocale(LC_CTYPE, $locale);
    foreach (["\xff8:mail", "ab\xc0://host", "\x80:path"] as $s) {
        var_dump(parse_url($s), parse_url($s, PHP_URL_SCHEME));
    }
}
setlocale(LC_CTYPE, $original);
