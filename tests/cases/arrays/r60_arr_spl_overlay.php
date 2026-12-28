<?php
// Renumbered integer keys can look like a list even when the first table
// was mixed. array_values shares the internal pointer only for packed lists.
$mixed = [9 => 'nine', -3 => 'minus'];
foreach ([array_merge($mixed), array_merge($mixed, ['end']),
          array_merge($mixed, [], ['end']), array_merge(['start'], $mixed)] as $out) {
    next($out);
    var_dump(key($out), key(array_values($out)), $out);
}

$name = str_repeat("k\0", 5);
$shared = 'before';
$lone = 'private';
$a = [$name => 1, 'second' => 2, 15 => 3];
$b = ['second' => &$shared, $name => &$lone, 'new' => null, 15 => 4];
unset($lone);
foreach ([array_merge($a, $b), array_replace($a, $b)] as $result) {
    $result[$name] = 'isolated';
    $result['second'] = 'after';
    $result[] = 'tail';
    var_dump($result, $shared, $a, $b);
}

$list = range(0, 19);
$list[2] =& $shared;
$list[11] =& $private;
$private = 'lone';
unset($private);
foreach ([1, 3, 8, 12, 20, 23] as $length) {
    $peer = array_fill(0, $length, null);
    foreach ([array_intersect_key($list, $peer), array_diff_key($list, $peer)] as $part) {
        if (isset($part[2])) $part[2] = $length;
        if (isset($part[11])) $part[11] = 'changed';
        $part[] = 'tail';
        var_dump(array_keys($part), $list[11], $shared);
    }
}
unset($list[0], $list[6]);
var_dump(array_slice($list, 0), array_slice($list, 0, null, true));
