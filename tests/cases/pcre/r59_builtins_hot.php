<?php
// Exercise an interior unmatched capture, trailing omissions and recursive
// use of the same cached pattern while a replacement is being assembled.
$pattern = '~(a)?(b)(c)?~';
foreach ([0, PREG_OFFSET_CAPTURE, PREG_UNMATCHED_AS_NULL, 0] as $flags) {
    foreach (['--', 'b', 'babc', 'b' . str_repeat('.', 150) . 'b'] as $input) {
        $seen = [];
        $callback = static function ($m) use ($pattern, $input, &$seen) {
            preg_match($pattern, $input, $nested);
            $seen[] = $m;
            $m[0] = 'changed';
            return $nested[0] . count($seen);
        };
        preg_match($pattern, $input);
        $result = preg_replace_callback($pattern, $callback, $input, -1, $count, $flags);
        var_dump($result, $count, preg_last_error(), $seen);
    }
}
$input = str_repeat('abc', 2);
foreach ([0, 1, -1] as $limit) {
    preg_match('~.~u', "\xff");
    $result = preg_replace_callback('~z~', static fn($m) => '!', $input, $limit, $count);
    debug_zval_dump($input, $result);
    var_dump($count, preg_last_error());
    unset($result);
}
