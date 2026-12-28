<?php
declare(strict_types=1);

function replaceRun(string $pattern, Closure $callback, string $text, int $limit, &$count) {
    return preg_replace_callback($pattern, $callback, $text, $limit, $count);
}
$encode = static fn(array $m): string => rawurlencode($m[0]);
$upper = static fn(array $m): string => strtoupper($m[0]);
$alias =& $count;
$pattern = '~[a-z\x00]+~';
for ($i = 0; $i < 150; ++$i) {
    replaceRun($pattern, $encode, "x\0!b!c", 1, $count);
}
// A partial run must never be published as complete. A warm complete run
// can be read with successively shorter limits and different transforms.
foreach (["a\0/b/c/d", "é:a\0:b", '---', 'a-b-c-d-e-f-g-h-i'] as $subject) {
    foreach ([1, -1, 2, 0, -2, 1, 9] as $limit) {
        foreach ([$encode, $upper] as $callback) {
            $r = replaceRun($pattern, $callback, $subject, $limit, $count);
            var_dump(bin2hex($r), $alias, preg_last_error());
        }
    }
}

// The input must remain intact until the count reference is assigned.
$same = "one\0two/three";
var_dump(bin2hex(replaceRun($pattern, $upper, $same, 2, $same)), $same);

// Vary interior bytes independently of the first and last words.
foreach ([8, 9, 16, 17, 24, 25, 31, 32, 33, 64, 65, 128, 129] as $size) {
    $text = str_repeat('.', $size);
    foreach ([0, 8, 16, 23, 24, $size - 9, $size - 1] as $pos) {
        if ($pos < 0 || $pos >= $size) continue;
        $changed = $text;
        $changed[$pos] = "\0";
        foreach ([$changed, $text, $changed] as $subject) {
            $n = preg_match($pattern, $subject, $m, PREG_OFFSET_CAPTURE);
            $out = replaceRun($pattern, $encode, $subject, -1, $count);
            $hit = strpos($out, '%');
            echo "$size $n ", $m[0][1] ?? '-', ' ', $alias, ' ', $hit === false ? '-' : $hit, "\n";
        }
    }
}

foreach (['~.~u', '~(?=.)~u', '~(a)~', '~a(*MARK:seen)~'] as $rx) {
    foreach (["éa", "\xff", "a\0"] as $s) {
        $r = replaceRun($rx, $encode, $s, 1, $count);
        var_dump($r === null ? null : bin2hex($r), $alias, preg_last_error());
    }
}
try {
    preg_replace_callback($pattern, $upper, 'a-b', 1, $count, PREG_OFFSET_CAPTURE);
} catch (TypeError $e) {
    echo get_class($e), "\n";
}
$old = ini_get('pcre.backtrack_limit');
foreach ([$old, '0', $old] as $limit) {
    ini_set('pcre.backtrack_limit', $limit);
    var_dump(replaceRun('~(*NO_JIT)a+~', $upper, 'aaa:aa', 1, $count), $alias, preg_last_error());
}
