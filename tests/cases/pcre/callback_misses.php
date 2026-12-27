<?php
function replaceText($pattern, $callback, $text, &$count) {
    return preg_replace_callback($pattern, $callback, $text, -1, $count, PREG_OFFSET_CAPTURE);
}

$seen = [];
$collect = static function ($matches) use (&$seen) {
    $seen[] = $matches[0];
    return '!';
};
$alias =& $count;
for ($i = 0; $i < 120; ++$i) {
    $count = 7;
    if (replaceText('/x/', $collect, 'abc', $count) !== 'abc' || $alias !== 0) {
        echo "unexpected replacement\n";
    }
}
foreach ([['/x/', 'axbxc'], ['/x/', 'abc'], ['/x/u', "\xff"], ['/x/u', 'abc'], ['/(?<n>x)/', 'abc']] as [$pattern, $text]) {
    var_dump(replaceText($pattern, $collect, $text, $count), $alias, preg_last_error());
}
var_dump($seen);
try {
    replaceText('/x/', 'missing_callback', 'abc', $count);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
class OldCount {
    public function __destruct() { echo "count released\n"; }
}
$count = new OldCount;
var_dump(replaceText('/x/', $collect, 'abc', $count), $alias);

// Reusing a compiled pattern must still apply the current match limits.
$original = ini_get('pcre.backtrack_limit');
$pattern = '/(*NO_JIT)^(a+)+$/';
foreach (['100000', '1', '1', '100000'] as $limit) {
    ini_set('pcre.backtrack_limit', $limit);
    var_dump(preg_match($pattern, 'aaaaa!'), preg_last_error());
    var_dump(preg_replace_callback($pattern, static fn($m) => 'matched', 'aaaaa!'), preg_last_error());
}
ini_set('pcre.backtrack_limit', $original);
