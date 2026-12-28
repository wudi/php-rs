<?php
declare(strict_types=1);

function checkLimit(string $pattern, string $text): void {
    var_dump(preg_match($pattern, $text), preg_last_error());
    $matches = ['old'];
    var_dump(preg_match($pattern, $text, $matches, PREG_OFFSET_CAPTURE), preg_last_error(), $matches);
}

$pattern = '~(*NO_JIT)^(a+)(b)?$~';
for ($i = 0; $i < 150; ++$i) {
    preg_match($pattern, 'aaa');
    preg_match($pattern, 'aaa!');
}

// Keep the number of settings constant across writes to different keys.
// The last write before the search need not be the one that changed a limit.
foreach (['pcre.backtrack_limit', 'pcre.recursion_limit'] as $key) {
    foreach (['0', '1000', '0'] as $value) {
        ini_set($key, $value);
        ini_set('precision', '15');
        checkLimit($pattern, 'aaa');
        ini_set('precision', '16');
        checkLimit($pattern, 'aaa!');
        ini_restore('precision');
        checkLimit($pattern, 'aaa');
    }
    ini_restore($key);
    ini_set('precision', '15');
    checkLimit($pattern, 'aaa');
    ini_restore('precision');
}

// JIT affects new compilations. Revisit both compiled patterns after restore.
ini_set('pcre.recursion_limit', '1');
$patterns = ['~^(a+)$~', '/^(a+)$/'];
foreach (['0', '1'] as $i => $mode) {
    ini_set('pcre.jit', $mode);
    checkLimit($patterns[$i], 'aaa');
}
ini_restore('pcre.jit');
foreach ($patterns as $re) checkLimit($re, 'aaa');
ini_restore('pcre.recursion_limit');
foreach ($patterns as $re) checkLimit($re, 'aaa');

// A nested search sees the new value. The outer search resumes with defaults.
var_dump(preg_replace_callback('~(*NO_JIT)[a-z]+~', static function ($m) use ($pattern) {
    ini_set('pcre.backtrack_limit', '0');
    checkLimit($pattern, 'aaa');
    ini_restore('pcre.backtrack_limit');
    ini_set('precision', '16');
    return strtoupper($m[0]);
}, 'a b c', -1, $count), $count, preg_last_error());
ini_restore('precision');
