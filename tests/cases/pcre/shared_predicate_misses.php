<?php
// Reuse the same pattern across predicates, set-order output and callbacks.
// Equal-length binary subjects differ only at an interior byte.
function checkSubject($re, $text, $callback, &$count, &$matches) {
    $count = 7;
    $matches = ['old'];
    $ok = preg_match($re, $text);
    $result = preg_replace_callback($re, $callback, $text, -1, $count);
    $sets = preg_match_all($re, $text, $matches, PREG_SET_ORDER | PREG_OFFSET_CAPTURE);
    return [$ok, $result, $sets, preg_last_error()];
}

$re = '~(*NO_JIT)a\x00b~u';
$seen = 0;
$callback = static function ($m) use (&$seen) {
    ++$seen;
    return strtoupper($m[0]);
};
$alias =& $count;
$output =& $matches;
for ($i = 0; $i < 100; ++$i) {
    checkSubject($re, 'axb', $callback, $count, $matches);
}
foreach (["a\0b", "a\0b", 'axb', "a\xffb", 'axb', "a\0b"] as $text) {
    var_dump(checkSubject($re, $text, $callback, $count, $matches), $alias, $output, $seen);
}
try {
    checkSubject($re, 'axb', 'missing_callback', $count, $matches);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}

// Changing an INI limit can turn a cached miss into a match error.
$re = '~(*NO_JIT)^(a+)+$~';
foreach (['pcre.backtrack_limit', 'pcre.recursion_limit'] as $setting) {
    $original = ini_get($setting);
    foreach (['100000', '100000', '1', '100000'] as $value) {
        ini_set($setting, $value);
        var_dump(preg_replace_callback($re, $callback, 'aaaa!', -1, $count), preg_last_error(), $alias);
        var_dump(preg_match_all($re, 'aaaa!', $matches, PREG_SET_ORDER), preg_last_error(), $output);
    }
    ini_set($setting, $original);
}
