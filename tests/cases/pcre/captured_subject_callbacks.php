<?php
declare(strict_types=1);

$pattern = '~(?<letter>é|x)(y)?~u';
$log = [];
$callback = static function (array $m) use (&$log, $pattern): string {
    static $number = 0;
    $log[] = [++$number, $m['letter'], $m[2]];
    preg_match($pattern, "x\0é", $nested);
    return $nested[0] . $number;
};
$flags = PREG_OFFSET_CAPTURE | PREG_UNMATCHED_AS_NULL;
$alias =& $count;
foreach ([1, 0, -1] as $limit) {
    $subjects = ['a' => "é\0xy", 8 => 'xé', 'empty' => ''];
    var_dump(preg_replace_callback($pattern, $callback, $subjects, $limit, $count, $flags), $alias);
}
var_dump($log);
var_dump(preg_replace_callback($pattern, $callback, "\xff", -1, $count, $flags), $alias, preg_last_error());

$order = [];
$record = static function ($m) use (&$order) {
    $order[] = bin2hex($m[0]);
    return strtoupper($m[0]);
};
var_dump(preg_replace_callback_array(['~a~' => $record, '~A|\x00~' => $record],
    ["aa\0", 'a'], 1, $count), $order, $alias);
try {
    preg_replace_callback('~.~', static function ($m) use (&$order) {
        $order[] = $m[0];
        if ($m[0] === 'b') throw new RuntimeException('stop');
        return '';
    }, ['a', 'bc', 'd']);
} catch (RuntimeException $e) {
    var_dump($e->getMessage(), $order);
}

// Reusing a predicate's first search must retain all offsets, even after
// another match in the callback. Empty retries and MARK need native data.
function probeThenReplace($re, $subject, $flags) {
    $ok = preg_match($re, $subject);
    $seen = [];
    $text = preg_replace_callback($re, static function ($m) use (&$seen, $re) {
        $seen[] = $m;
        preg_match($re, 'z');
        return '#';
    }, $subject, -1, $count, $flags);
    return [$ok, $seen, $text, $count, preg_last_error()];
}
foreach (['~(a)?(b)~', '~(?<s>é)(x)?~u', '~(?=b)|b~', '~b(*MARK:tag)~',
          '~(a)(b)(c)(d)~'] as $re) {
    for ($i = 0; $i < 100; ++$i) {
        probeThenReplace($re, 'z', $flags);
    }
    foreach (["\0béabcd", "éx\0b", 'b'] as $text) {
        var_dump(probeThenReplace($re, $text, $flags));
    }
}

$re = '~(?<left>a)?(?<right>b)~';
foreach (["\0b", "ab\0b", "é\0b"] as $s) {
    var_dump(preg_match($re, $s), preg_match($re, $s, $captures, $flags), $captures);
}
