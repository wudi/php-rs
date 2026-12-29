<?php
function testBytes($pattern, $s) {
    return preg_match($pattern, $s);
}
function upperRun($s, $limit, &$count) {
    return preg_replace_callback('~[a-z]+~', static fn($m) => strtoupper($m[0]), $s, $limit, $count);
}
foreach ([1, 4, 7, 8, 9, 15, 16, 17, 23, 24, 25, 32, 33, 63, 64, 65, 96, 128, 129] as $len) {
    $base = str_repeat('x', $len);
    $result = '';
    foreach ([0, intdiv($len, 2), $len - 1] as $pos) {
        $edit = $base;
        $edit[$pos] = "\0";
        foreach ([$base, $edit, $edit, $base] as $s) {
            $result .= testBytes('~\x00~', $s) . testBytes('~^[a-z]+$~D', $s);
        }
    }
    echo $len, ' ', $result, "\n";
}
foreach (["x", "é", "ÿ", "\xff", "\xff", "é", "a\x80", '', "x"] as $s) {
    var_dump(testBytes('~^.$~u', $s), preg_last_error());
}
foreach (['', '!!!', 'abc', '12ab34', "a\0bc", 'a-b-c-d', str_repeat('ab!', 12)] as $s) {
    foreach ([-1, 0, 1, 2, -1] as $limit) {
        $count = 99;
        var_dump(upperRun($s, $limit, $count), $count);
    }
}
foreach (['a b+c', 'a b+c', '%20%2b', "\xff\0", 'abc', 'a b+c'] as $s) {
    $encoded = preg_replace_callback('~[^a-z]+~', static fn($m) => rawurlencode($m[0]), $s, -1, $count);
    var_dump($encoded, $count);
    $decoded = preg_replace_callback('~(?:%[0-9A-F]{2})+~', static fn($m) => rawurldecode($m[0]), $encoded, -1, $count);
    var_dump(bin2hex($decoded), $count);
}
$count = 123;
$seen = [];
try {
    preg_replace_callback('~[a-z]+~', function ($m) use (&$seen) {
        $seen[] = upperRun('a-b-c', 1, $inner);
        $seen[] = testBytes('~[a-z]+~', $m[0]);
        if (count($seen) == 4) {
            throw new Exception('stop');
        }
        return $m[0];
    }, 'a-b-c', -1, $count);
} catch (Exception $e) {
    var_dump($e->getMessage(), $seen, $count, preg_last_error());
}
var_dump(upperRun('a-b-c', -1, $count), $count);
