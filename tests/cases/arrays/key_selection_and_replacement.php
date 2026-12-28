<?php
$shared = 'start';
$rows = ['x' => 'first', '01' => null, 7 => false, 'X' => &$shared, -3 => 'last'];
$rows["a\0B"] = "binary";
$rows['Ä'] = 'non-ASCII';
$rows['gone'] = 1;
unset($rows['gone']);
$lower = array_change_key_case($rows);
$upper = array_change_key_case($rows, CASE_UPPER);
$lower['x'] = 'updated';
var_dump($lower, $upper, $rows, $shared);

foreach (['array_diff_key', 'array_intersect_key'] as $select) {
    $a = ['X' => null, '01' => true, 7 => new stdClass];
    $b = ['01' => 0, -3 => false, 'X' => 'x'];
    var_dump($select($rows), $select($rows, $rows), $select($rows, []));
    var_dump($select($rows, $a), $select($rows, $a, $b));
    try {
        $select([], $a, false);
    } catch (TypeError $e) {
        echo $e->getMessage(), "\n";
    }
}
$intersection = array_intersect_key($rows, ['X' => null]);
$difference = array_diff_key($rows, ['x' => true]);
$intersection['X'] = 'aliased';
var_dump($difference['X'], $shared);

function freshTable($value) {
    $a = ['x' => $value, -5 => 1, 4 => 2, 'end' => 3, 12 => 4];
    unset($a[12]);
    next($a);
    return $a;
}
$overlay = [4 => &$shared, 'x' => 'new', 2 => null];
$replaced = array_replace(freshTable('old'), $overlay);
$replaced[4] = 'replaced';
$replaced[] = 'tail';
var_dump(key($replaced), $replaced, $shared);
$source = freshTable('old');
$copy = array_replace($source, []);
$copy['x'] = 5;
var_dump($source, $copy, array_replace($source, $overlay, ['end' => 8]));
$same = array_replace($source, $source);
$same['x'] = 'private';
var_dump($source['x'], $same);
$temporary = array_replace(explode(',', 'a,b'), [1 => 'new', 'more' => true]);
$temporary[] = 'next';
var_dump($temporary);
