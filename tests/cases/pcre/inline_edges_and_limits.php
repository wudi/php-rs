<?php
declare(strict_types=1);

function probeEdges(string $pattern, string $subject, int $flags, int $offset, &$matches, &$count): array {
    $hit = preg_match($pattern, $subject);
    $result = preg_match($pattern, $subject, $matches, $flags, $offset);
    $err = preg_last_error();
    $out = preg_replace($pattern, '<$1>', $subject, 1, $count);
    return [$hit, $result, $err, $out === null ? null : bin2hex($out), preg_last_error()];
}

$alias =& $matches;
$replaced =& $count;
$pattern = '~(?<letter>A)(b)?~';
foreach ([0, 1, 7, 8, 9, 15, 16, 17, 24, 32, 33, 127, 128, 129] as $length) {
    $base = str_repeat("\0", $length);
    foreach ([0, intdiv($length, 2), max(0, $length - 1)] as $pos) {
        $s = $base;
        if ($length) {
            $s[$pos] = 'A';
        }
        foreach ([$base, $s, $s, $base] as $text) {
            foreach ([0, PREG_OFFSET_CAPTURE | PREG_UNMATCHED_AS_NULL] as $flags) {
                var_dump(probeEdges($pattern, $text, $flags, 0, $matches, $count), $alias, $replaced);
            }
        }
    }
}
foreach (["é\0β", "é\xffβ", "é\0β"] as $s) {
    foreach ([0, 1, 2, -2, 0] as $offset) {
        var_dump(probeEdges('~(β)~u', $s, PREG_OFFSET_CAPTURE, $offset, $matches, $count), $alias, $replaced);
    }
}
foreach (['pcre.backtrack_limit', 'pcre.recursion_limit'] as $key) {
    $old = ini_get($key);
    foreach ([$old, '0', '1', $old] as $limit) {
        ini_set($key, $limit);
        for ($i = 0; $i < 2; $i++) {
            var_dump(probeEdges('~(*NO_JIT)^(A+)$~', str_repeat('A', 16), 0, 0, $matches, $count), $alias, $replaced);
        }
    }
    ini_restore($key);
}
