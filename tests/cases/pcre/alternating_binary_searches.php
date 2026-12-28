<?php
function searchBytes(string $pattern, string $text) {
    return preg_match($pattern, $text);
}
function encodeMatches(string $pattern, string $text, int $limit, &$count) {
    return preg_replace_callback($pattern, static fn($m) => rawurlencode($m[0]), $text, $limit, $count);
}

// Mutate the same string between searches. Keep both ends and the middle
// of the pattern constant, including a literal NUL inside a comment.
foreach ([0, 8, 16, 32, 64, 128] as $padding) {
    $results = [];
    $pattern = '~(?#..' . str_repeat('.', $padding) . "\0)a(?#" . str_repeat('.', $padding) . ')~';
    $pos = strpos($pattern, 'a');
    for ($i = 0; $i < 120; ++$i) {
        $pattern[$pos] = 'abc'[$i % 3];
        $results[] = searchBytes($pattern, "a\0b");
    }
    echo implode('', $results), "\n";
}

foreach (['~\A[^\x00-\x1f]+\z~', '~^[ab\xff]*$~D', '~[\x00\x80-\xff]~', '~[αβ]+~u'] as $pattern) {
    foreach ([7, 8, 9, 16, 17, 32, 33, 63, 64, 65, 128, 129] as $n) {
        $s = str_repeat('a', $n);
        foreach (["\xff", "b", "\0", "α", "a", "\0"] as $byte) {
            $text = substr_replace($s, $byte, intdiv($n, 3), strlen($byte));
            $hit = searchBytes($pattern, $text);
            $err = preg_last_error();
            $all = preg_match_all($pattern, $text, $m, PREG_SET_ORDER | PREG_OFFSET_CAPTURE);
            $out = encodeMatches($pattern, $text, -1, $count);
            echo json_encode([$hit, $err, $all, $m[0][0][1] ?? null,
                $out === null ? null : bin2hex($out), $count, preg_last_error()]), "\n";
        }
    }
}

// A cached complete run can be replayed with a smaller limit. An edited
// interior byte must invalidate both the miss and the saved span offsets.
foreach (["a b\0c", "a b\0c", "a.b.c", "a.b.c", "a\0b c"] as $text) {
    foreach ([-1, 0, 1, 2] as $limit) {
        $out = encodeMatches('~[ \x00]~', $text, $limit, $count);
        var_dump(bin2hex($out), $count, preg_last_error());
    }
}

$old = ini_get('pcre.backtrack_limit');
foreach ([$old, 1, $old, 0, $old] as $limit) {
    ini_set('pcre.backtrack_limit', $limit);
    foreach (['~(*NO_JIT)(a+)+$~', '~(*NO_JIT)(?=a)~', '~(*NO_JIT)b~'] as $pattern) {
        foreach (['aaaa!', 'aaaa', 'aaaa!'] as $text) {
            var_dump(searchBytes($pattern, $text), preg_last_error());
            var_dump(encodeMatches($pattern, $text, 1, $count), $count, preg_last_error());
        }
    }
}
var_dump(@preg_match('~[~', 'x'), preg_last_error(), searchBytes('~x~', 'x'), preg_last_error());

// Reuse every byte as a predicate and then ask for real captures.
foreach (['~([a-z]|\x00)~', '~(?=\w)|\xff~', '~\p{L}~u', '~(*NO_JIT)(?=.)~s'] as $pattern) {
    foreach ([$old, $old, 0, 1, $old] as $limit) {
        ini_set('pcre.backtrack_limit', $limit);
        $results = '';
        for ($i = 0; $i < 256; ++$i) {
            $text = chr($i);
            $hit = searchBytes($pattern, $text);
            $results .= ($hit === false ? 'E' : $hit) . preg_last_error();
        }
        echo crc32($results), "\n";
        foreach (["\0", 'a', '!', "\xff"] as $text) {
            var_dump(preg_match($pattern, $text, $m, PREG_OFFSET_CAPTURE), $m, preg_last_error());
        }
    }
}
