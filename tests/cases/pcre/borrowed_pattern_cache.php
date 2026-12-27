<?php
function acceptsBytes($pattern, $subject) {
    return preg_match($pattern, $subject);
}

$pattern = '~\A[\x00-\x7f\x80\xff]+\z~';
$bytes = "\0A\x7f\x80\xff";
for ($i = 0; $i < 150; ++$i) {
    acceptsBytes($pattern, $bytes);
}
foreach ([3, 4, 5, 7, 8, 9, 63, 64] as $length) {
    $text = substr(str_repeat($bytes, 13), 0, $length);
    var_dump(acceptsBytes($pattern, $text), acceptsBytes($pattern, strrev($text)));
    for ($j = 0; $j < min($length, 5); ++$j) {
        $bad = $text;
        $bad[$j] = "\xfe";
        var_dump(acceptsBytes($pattern, $bad));
    }
}

// Evict older patterns during a nested match. The outer replacement still
// needs its compiled pattern and captures for the rest of the subject.
$alias =& $count;
$result = preg_replace_callback('~(?<unit>.)~u', function ($m) use ($pattern, $bytes) {
    static $first = true;
    if ($first) {
        $first = false;
        for ($i = 0; $i < 4100; ++$i) {
            preg_match("~(?#$i)q~", 'q');
        }
    }
    var_dump(acceptsBytes($pattern, $bytes), preg_last_error());
    return bin2hex($m['unit']);
}, "π\0é", -1, $count);
var_dump($result, $alias);

$old = ini_get('pcre.backtrack_limit');
foreach (['0', $old, '1', $old] as $limit) {
    ini_set('pcre.backtrack_limit', $limit);
    var_dump(acceptsBytes($pattern, $bytes), preg_last_error());
    var_dump(acceptsBytes('~(*NO_JIT)^a+$~', 'aaaa'), preg_last_error());
}
foreach (["π", "\xff", "π"] as $text) {
    var_dump(preg_match_all('~z~u', $text, $matches, PREG_SET_ORDER), $matches, preg_last_error());
}
