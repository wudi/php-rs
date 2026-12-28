<?php
declare(strict_types=1);

function probeSet(string $re, string $s, int $offset): array {
    $test = preg_match($re, $s);
    $error = preg_last_error();
    $rc = preg_match($re, $s, $m, PREG_OFFSET_CAPTURE | PREG_UNMATCHED_AS_NULL, $offset);
    return [$test, $error, $rc, preg_last_error(), $m];
}

// Alternate hits and misses with equal lengths and equal ends. Exceed the
// cache capacity, then revisit the subjects in the opposite order.
$re = '~(?<byte>\x00|\xff)(!)?~';
$rows = [];
for ($i = 0; $i < 800; ++$i) {
    $s = '12345678' . sprintf('%04d', $i) . ["\0!", "\xff.", '..'][$i % 3] . 'abcdefgh';
    $rows[] = $s;
    probeSet($re, $s, 0);
}
foreach (array_reverse($rows) as $s) {
    [$test, $before, $rc, $after, $m] = probeSet($re, $s, 0);
    echo $test, $before, $rc, $after, ' ', bin2hex($m['byte'][0] ?? ''), ' ',
        $m['byte'][1] ?? -1, ' ', $m[2][1] ?? -1, "\n";
}
foreach ([0, 1, 3, 4, 7, 8, 9, 15, 16, 17, 24, 25, 32, 33, 127, 128, 129] as $length) {
    $s = str_repeat('.', $length);
    foreach (["\0", '.', "\xff", "\0"] as $c) {
        if ($length) $s[intdiv($length, 2)] = $c;
        var_dump(probeSet($re, $s, 0), probeSet($re, $s, $length));
    }
}

$re = '~(?<word>é|β)(!)?~u';
$flags = PREG_OFFSET_CAPTURE | PREG_UNMATCHED_AS_NULL;
foreach (["é.β!", "é.\xff!", "é.β!", '...'] as $s) {
    foreach ([0, 1, -3, 0] as $offset) {
        var_dump(probeSet($re, $s, $offset));
        var_dump(preg_match_all($re, $s, $all, PREG_SET_ORDER | $flags, $offset), $all, preg_last_error());
    }
    foreach ([0, 1, -1] as $limit) {
        $out = preg_replace_callback($re, static function ($m) use ($re) {
            preg_match($re, 'β!', $nested);
            return $m['word'][1] . $nested[1] . ($m[2][0] ?? '?');
        }, $s, $limit, $count, $flags);
        var_dump($out, $count, preg_last_error());
    }
}
$re = '~(*NO_JIT)^(a+)+$~';
foreach (['100000', '1', '100000'] as $limit) {
    ini_set('pcre.backtrack_limit', $limit);
    var_dump(probeSet($re, 'aaaa!', 0));
}
ini_restore('pcre.backtrack_limit');
