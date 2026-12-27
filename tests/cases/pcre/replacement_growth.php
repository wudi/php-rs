<?php
// Vary the tail independently of the first match and the replacement size.
function rewrite($input, $replacement, $limit, &$count) {
    return preg_replace_callback('/x/', $replacement, $input, $limit, $count);
}
$alias =& $count;
foreach ([0, 1, 31, 251, 252, 253, 1024] as $size) {
    $text = "a\0x" . str_repeat('.', $size) . 'xx';
    foreach (['', 'y', "z\0", str_repeat('-', 300)] as $rep) {
        foreach ([1, -1] as $limit) {
            $value = rewrite($text, static fn($m) => $rep, $limit, $count);
            $literal = preg_replace('/x/', $rep, $text, $limit, $n);
            var_dump(strlen($value), crc32($value), $alias, $value === $literal && $n === $count);
        }
    }
}
$i = 0;
var_dump(rewrite('x-x-x', static function ($m) use (&$i) {
    return preg_replace('/x/', str_repeat('!', ++$i), $m[0]);
}, -1, $count), $alias);
var_dump(preg_replace_callback('/(?:|x)/', static fn($m) => '[' . $m[0] . ']', 'ax', -1, $count), $alias);

// An unrelated override must not mask newly changed limits or their removal.
ini_set('precision', '12');
$pattern = '/(*NO_JIT)^(a+)+$/';
for ($i = 0; $i < 2; ++$i) {
    var_dump(preg_match($pattern, 'aaaaa!'), preg_last_error());
    ini_set('pcre.backtrack_limit', '1');
    var_dump(preg_match($pattern, 'aaaaa!'), preg_last_error());
    ini_restore('pcre.backtrack_limit');
}
