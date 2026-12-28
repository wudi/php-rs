<?php
// A singleton may retain a stale append index, a hole or a string key.
$n = 7;
$zero = [&$n, 'removed'];
unset($zero[1]);
next($zero);
$hole = [1, 2];
unset($hole[0]);
foreach ([$zero, $hole, ['0x' => 4], [-1 => 6], [null], []] as $input) {
    $out = array_map(static function ($v) use (&$n) {
        ++$n;
        return [$v, $n];
    }, $input);
    $out[] = 'tail';
    var_dump($out, key($input), current($input));
}
var_dump(array_map(static function (&$v) { return ++$v; }, [&$n]), $n);

foreach (['a', 'b', 'c', 'none'] as $reject) {
    $seen = [];
    $kept = array_filter(explode(',', 'a,b,c'), static function ($part) use (&$seen, $reject) {
        $seen[] = array_map(static fn($s) => strtoupper($s), [$part])[0];
        return $part !== $reject;
    });
    $kept[] = 'tail';
    var_dump($seen, $kept);
}
try {
    array_map(static fn($v) => throw new RuntimeException($v), ['stop']);
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
}
