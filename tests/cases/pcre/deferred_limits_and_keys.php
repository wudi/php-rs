<?php
declare(strict_types=1);

function predicate(string $pattern, string $value): int|false {
    return preg_match($pattern, $value);
}

$class = '~^[a-c\x00\xff]+$~D';
$byte = '~^a$~';
$search = '~(*NO_JIT)^(a+)(b)?$~';
$encode = static fn(array $m): string => rawurlencode($m[0]);
$spaces = '~(*NO_JIT)[\x00 ]+~u';
for ($i = 0; $i < 120; ++$i) {
    predicate($class, str_repeat('a', 41));
    predicate($byte, 'a');
    preg_match($search, 'aaa', $m);
    preg_replace_callback($spaces, $encode, 'a b c', -1, $count);
}

// A restored limit can first be observed by a cached byte or class.
// The next native search must also see the restored configuration.
foreach (['pcre.backtrack_limit', 'pcre.recursion_limit'] as $key) {
    foreach (['0', '1', '1000'] as $limit) {
        ini_set($key, $limit);
        var_dump(preg_match($search, 'aaa', $m), preg_last_error(), $m);
        var_dump(preg_replace_callback($spaces, $encode, 'a b c', -1, $count), $count, preg_last_error());
        ini_restore($key);
        var_dump(predicate($byte, 'a'), predicate($class, str_repeat('a', 41)));
        var_dump(preg_match($search, 'aaab', $m, PREG_OFFSET_CAPTURE), $m, preg_last_error());
        var_dump(preg_replace_callback($spaces, $encode, "é \0a b", 1, $count), $count, preg_last_error());
    }
}

// Exercise overlapping tails, changing both halves of a block and then
// failing in a later block. A failed byte must never become a proof.
foreach ([7, 8, 16, 17, 31, 32, 33, 47, 48, 49, 63] as $n) {
    $s = str_repeat('a', $n);
    foreach (['a', 'b', 'c', "\xff", "\0"] as $byte) {
        predicate($class, str_repeat($byte, $n));
    }
    foreach (array_unique([0, 7, 8, 15, 16, 23, 31, 32, 47, 48, $n - 1]) as $i) {
        if ($i >= $n) continue;
        $s[0] = $i % 2 ? 'b' : 'c';
        $s[$i] = '!';
        echo predicate($class, $s), predicate($class, $s);
        $s[$i] = $i % 2 ? "\xff" : "\0";
        echo predicate($class, $s), predicate($class, $s);
    }
    echo "\n";
}

// Equal-length keys with identical ends must compare the middle as well.
foreach ([17, 32, 33, 40, 48, 49] as $n) {
    $from = substr(implode(range('A', 'Z')) . implode(range('a', 'z')), 0, $n);
    $to = str_repeat('.', $n);
    $at = intdiv($n, 2);
    $re = '~' . str_repeat('x', $n - 2) . '~';
    $subject = str_repeat('x', $n - 2);
    foreach (['x', 'y', 'x'] as $c) {
        $re[$at + 1] = $to[$at] = $c;
        var_dump(predicate($re, $subject), strtr($from, $from, $to));
    }
    $text = str_repeat('a', $n);
    foreach ([' ', 'a', "\0", "\xff", ' '] as $c) {
        $text[$at] = $c;
        foreach ([-1, 1] as $limit) {
            $result = preg_replace_callback($spaces, $encode, $text, $limit, $count);
            $error = preg_last_error();
            echo json_encode(['value' => $result, 'count' => $count, 'error' => $error]), "\n";
        }
    }
}

// Preserve JSON escaping and error state for valid and malformed UTF-8.
foreach (["é / β", "é \xff β", "é / β"] as $text) {
    $out = preg_replace_callback($spaces, $encode, $text, -1, $count);
    $row = ['source' => $text, 'result' => $out, 'count' => $count, 'error' => preg_last_error()];
    var_dump(json_encode($row), json_last_error());
    var_dump(json_encode($row, JSON_UNESCAPED_UNICODE | JSON_INVALID_UTF8_SUBSTITUTE), json_last_error());
}
