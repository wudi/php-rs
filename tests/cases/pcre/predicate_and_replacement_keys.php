<?php
declare(strict_types=1);

function validateClass(string $regex, string $value) {
    return preg_match($regex, $value);
}

function transformMatches(string $regex, string $value, int $limit, &$count) {
    return preg_replace_callback($regex, static fn($m) => rawurlencode($m[0]), $value, $limit, $count);
}

// Warm two different classes, then change one byte at every position.
// Each class has to reject a byte accepted by the other.
$patterns = ['~^[^\x00\xff]+$~D', '~\A[a-z\x00]*\z~'];
foreach ([1, 7, 8, 16, 17, 31, 32, 33, 47, 48, 49, 63, 64] as $length) {
    $text = str_repeat('a', $length);
    foreach ($patterns as $pattern) {
        for ($i = 0; $i < 100; ++$i) {
            validateClass($pattern, $text);
        }
        foreach (["b", "\0", "\xff", "!", "\n"] as $byte) {
            for ($at = 0; $at < $length; ++$at) {
                $next = $text;
                $next[$at] = $byte;
                echo validateClass($pattern, $next), validateClass($pattern, $text);
            }
            echo ' ', preg_last_error(), "\n";
        }
    }
}

// Change both sampled bytes and bytes between the samples. On long
// subjects, changes at index 16 alone all select the same set.
// The saved miss, offsets, callback count and limits all follow the full key.
$pattern = '~[\x00\x80-\xff]+~';
foreach ([17, 32, 43, 64, 128, 129] as $length) {
    foreach ([8, 16, $length - 9, intdiv($length, 2)] as $at) {
        foreach ([".", "\x80", "\0", "A", "\xff", "B", "."] as $byte) {
            $s = str_repeat('.', $length);
            $s[$at] = $byte;
            $s[$length - 1] = $byte === "\x80" ? "\xff" : '.';
            var_dump(validateClass($pattern, $s), preg_match_all($pattern, $s, $m, PREG_SET_ORDER | PREG_OFFSET_CAPTURE), $m);
            foreach ([1, 0, -1] as $limit) {
                var_dump(bin2hex(transformMatches($pattern, $s, $limit, $count)), $count, preg_last_error());
            }
        }
    }
}

$old = ini_get('pcre.backtrack_limit');
foreach ([$old, '0', '1', $old] as $limit) {
    ini_set('pcre.backtrack_limit', $limit);
    foreach (['~^[^x]+$~D', '~(*NO_JIT)^a+$~', '~é~u'] as $pattern) {
        foreach ([str_repeat('a', 48), str_repeat('a', 47) . 'x', "é", "\xff"] as $s) {
            var_dump(validateClass($pattern, $s), preg_last_error());
            var_dump(transformMatches($pattern, $s, -1, $count), $count, preg_last_error());
        }
    }
}
var_dump(@validateClass('~[~', 'a'), preg_last_error(), validateClass('~^a$~D', 'a'), preg_last_error());
