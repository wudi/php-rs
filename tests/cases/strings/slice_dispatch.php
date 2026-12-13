<?php
// Compare positional, dynamic and named calls on binary strings and extreme limits.
$split = 'explode';
$slice = 'substr';
foreach (["", "a", "a::b::::", "::x::", "xx\0yy\0", "aaaaa", "\xffA::B\0"] as $s) {
    foreach (["::", "\0", "aa", "x"] as $sep) {
        foreach ([PHP_INT_MIN, -8, -2, -1, 0, 1, 2, 3, PHP_INT_MAX] as $n) {
            $a = explode($sep, $s, $n);
            $b = $split($sep, $s, $n);
            $c = explode(limit: $n, string: $s, separator: $sep);
            if ($a !== $b || $a !== $c) echo "split mismatch\n";
            echo serialize($a), "\n";
        }
    }
    foreach ([PHP_INT_MIN, -2, 0, 1, 2, PHP_INT_MAX] as $start) {
        foreach ([PHP_INT_MIN, -1, null, 0, 1, PHP_INT_MAX] as $length) {
            $a = substr($s, $start, $length);
            $b = $slice($s, $start, $length);
            $c = substr(length: $length, offset: $start, string: $s);
            if ($a !== $b || $a !== $c) echo "slice mismatch\n";
            echo bin2hex($a), "\n";
        }
    }
    $original = $s;
    $lower = strtolower($s);
    $upper = strtoupper(string: $s);
    $pieces = explode("::", $s);
    $pieces[0] .= "!";
    var_dump(bin2hex($lower), bin2hex($upper), $s === $original);
}
try {
    explode("", "test", -1);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
