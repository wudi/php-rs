<?php
// A compiled pattern must not keep the caller's PHP string alive.
function warmPattern($pattern) {
    for ($i = 0; $i < 150; ++$i) {
        preg_match($pattern, "aaaaa");
    }
    debug_zval_dump($pattern);
}
warmPattern("~" . str_repeat("a", 5) . "~");

function replaceText($pattern, $replacement, $subject) {
    return preg_replace($pattern, $replacement, $subject);
}

// Equal lengths and middle bytes, including embedded NULs.
foreach (["~a\0x~", "~b\0x~", "~a\0x~"] as $pattern) {
    for ($i = 0; $i < 3; ++$i) {
        $text = "a\0xb\0x";
        var_dump(preg_match($pattern, $text, $m), bin2hex($m[0]));
        echo bin2hex(replaceText($pattern, "Z\0", $text)), "\n";
    }
}
for ($i = 0; $i < 150; ++$i) {
    replaceText('~(x+)~', 'ok', 'x-y-xx');
}
foreach ([0, 1, 8, 9, 32] as $n) {
    $text = str_repeat('xx-', $n);
    foreach (['', 'expanded', '<$1>', '\\1'] as $value) {
        var_dump(replaceText('~(x+)~', $value, $text));
    }
}
foreach (['~x~', '~(?:|x)~', '~x\\Ky~', '~.~u'] as $pattern) {
    foreach (['xxx', 'xy', "\xff", 'xxx'] as $subject) {
        var_dump(replaceText($pattern, '', $subject), preg_last_error());
    }
}
$old = ini_get('pcre.backtrack_limit');
foreach (['10000', '1', '10000'] as $limit) {
    ini_set('pcre.backtrack_limit', $limit);
    var_dump(replaceText('~(*NO_JIT)^(a+)+$~', 'b', 'aaaaa!'), preg_last_error());
}
ini_set('pcre.backtrack_limit', $old);
