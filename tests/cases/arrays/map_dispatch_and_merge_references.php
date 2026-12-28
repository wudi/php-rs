<?php
// Direct closures, bulk string transforms and resolved calls must all
// preserve the input keys. Empty inputs retain their next integer key.
$empty = [6 => 'removed'];
unset($empty[6]);
$sparse = ['a', 'b', 'c'];
unset($sparse[1]);
$upper = static fn($s) => strtoupper($s);
$wrap = static fn($s) => "[$s]";
foreach ([$empty, ['a'], ['a', 'b'], $sparse, ['x' => 'a'], [7 => 'b']] as $rows) {
    foreach ([$wrap, $upper, 'strtoupper', strtoupper(...)] as $callback) {
        $out = array_map($callback, $rows);
        $out[] = 'end';
        echo json_encode($out), "\n";
    }
}

$next = 'before';
$input = ['first', &$next];
$seen = array_map(static function ($v) use (&$next, &$input) {
    if ($v === 'first') {
        $next = 'after';
        $input[] = 'new';
    }
    return $v;
}, $input);
var_dump($seen, $input);
var_dump(array_map(static function (&$s) { return $s .= '!'; }, [&$next]), $next);
try {
    array_map(static fn($v) => throw new Exception($v), ['stop']);
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}

// A lone reference separates, while a shared one survives renumbering.
$lone = 'left';
$left = [&$lone];
unset($lone);
$shared = 'right';
$right = [-4 => &$shared];
$merged = array_merge($left, $right);
var_dump(ReflectionReference::fromArrayElement($merged, 0) === null,
         ReflectionReference::fromArrayElement($merged, 1) !== null);
$merged[0] = 'copy';
$merged[1] = 'changed';
var_dump($left, $right, $merged, $shared);
$object = new stdClass();
var_dump(array_merge([$object], [[1]])[0] === $object);
var_dump(array_merge(['key' => 'a'], ['key' => 'b'], [9 => 'last']));
foreach ([[], $right, ['name' => 2], $sparse] as $rows) {
    var_dump(array_merge([], $rows), array_merge($rows, []));
}
