<?php
function freshBase() {
    $a = ['first' => 1, 9 => 2, '09' => 3, -4 => 4];
    unset($a[9]);
    end($a);
    next($a);
    return $a;
}

$base = freshBase();
$alias = $base;
foreach ([array_replace(freshBase(), []), array_replace($base, []),
          array_replace(freshBase(), ['first' => 7]), array_replace($base, ['first' => 7]),
          array_replace($base, ["new\0key" => 8]), array_replace($base, $base)] as $copy) {
    $copy[] = 'tail';
    var_dump(key($copy), $copy);
}
var_dump(key($base), $base, $alias === $base);

$empty = [21 => 'gone'];
unset($empty[21]);
$list = ['start', 'end', 'gone'];
unset($list[2]);
next($list);
foreach ([array_replace([], []), array_replace($empty, []),
          array_replace($empty, ['a' => 5]), array_replace($empty, $list),
          array_replace([], [4 => 'four', '04' => 'padded', -2 => 'minus'])] as $copy) {
    $copy[] = 'tail';
    var_dump(key($copy), $copy);
}

$left = 1;
$right = 2;
$base = ['keep' => &$left, 'replace' => &$left, 'other' => 3];
$overlay = ['replace' => &$right];
$copy = array_replace($base, $overlay);
$copy['replace'] = 4;
$copy['keep'] = 5;
var_dump($base, $copy, $overlay, $left, $right);

$lone = 'held';
$source = [&$lone, 'next'];
unset($lone);
$separated = array_replace($source, []);
$merged = array_replace([], $source);
$merged[0] = 'via overlay';
var_dump($source, $separated, $merged);
$source = [&$right];
$named = 'array_replace';
$dynamic = $named(...[freshBase(), $source]);
$dynamic[0] = 'dynamic';
var_dump($right, $dynamic, array_replace($base, [], $overlay, ['last' => 0]));

foreach (['key', 3] as $key) {
    $temp = 'original';
    $overlay = [$key => &$temp];
    unset($temp);
    $single = array_replace($base, $overlay);
    $multi = array_replace([], $overlay, ['after' => true]);
    $single[$key] = 'single';
    $multi[$key] = 'multi';
    var_dump($overlay[$key], $single[$key], $multi[$key]);
}

// Read the exhausted pointer before an append can separate the result.
$private = array_replace(freshBase(), []);
$overwritten = array_replace(freshBase(), ['first' => 8]);
$original = freshBase();
$duplicate = array_replace($original, []);
var_dump(key($private), key($overwritten), key($original), key($duplicate));
