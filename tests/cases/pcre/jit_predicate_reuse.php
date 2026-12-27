<?php
function testPattern($pattern, $text) {
    return preg_match($pattern, $text);
}

$pattern = '~a(.)b~s';
for ($i = 0; $i < 120; ++$i) {
    testPattern($pattern, "a\0b");
}
$seen = [];
$callback = static function ($match) use (&$seen) {
    $seen[] = bin2hex($match[1]);
    return '!';
};
foreach ([$pattern, '~a(x)b~s', $pattern] as $re) {
    foreach (["a\0b", 'axb', "a\0b", 'abb', 'abb', ''] as $text) {
        var_dump(testPattern($re, $text), testPattern($re, $text));
        var_dump(preg_replace_callback($re, $callback, $text, -1, $count), $count);
    }
}
var_dump($seen);

$limit = ini_get('pcre.backtrack_limit');
foreach (['100000', '100000', '1', '100000'] as $n) {
    ini_set('pcre.backtrack_limit', $n);
    var_dump(testPattern('~^(a+)+$~', 'aaaaa!'), preg_last_error());
}
ini_set('pcre.backtrack_limit', $limit);
foreach (["abc", "a\xffc", "abc", "abc"] as $text) {
    var_dump(testPattern('~^...$~u', $text), preg_last_error());
}
