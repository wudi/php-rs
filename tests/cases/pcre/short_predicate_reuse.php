<?php
function matchesText(string $pattern, string $text) {
    return preg_match($pattern, $text);
}

$pattern = '~(*NO_JIT)^a.b$~sD';
for ($i = 0; $i < 150; ++$i) {
    matchesText($pattern, "a\0b");
}
// Alternating subjects and patterns with equal lengths and prefixes.
foreach ([$pattern, '~(*NO_JIT)^a.c$~sD', $pattern] as $re) {
    foreach (["a\0b", "a\0c", "a\0c", "a\0b", '', str_repeat('a', 33)] as $s) {
        var_dump(matchesText($re, $s));
    }
}
foreach (['x', 'x', "\xff", 'x', 'x'] as $s) {
    var_dump(matchesText('~(*NO_JIT)^.$~u', $s), preg_last_error());
}
var_dump(preg_match($pattern, "a\0b", $captures), $captures);

$re = '~(*NO_JIT)^(a+)+$~';
foreach (['pcre.backtrack_limit', 'pcre.recursion_limit'] as $setting) {
    $old = ini_get($setting);
    foreach (['100000', '100000', '1', '100000'] as $limit) {
        ini_set($setting, $limit);
        var_dump(matchesText($re, 'aaaaa!'), preg_last_error());
    }
    ini_set($setting, $old);
}
