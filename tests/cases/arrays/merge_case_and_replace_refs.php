<?php
$shared = 'shared';
$lone = 'lone';
$dense = [&$shared, &$lone, 'removed'];
unset($lone, $dense[2]);
next($dense);
$copy = array_change_key_case($dense);
$copy[0] = 'changed';
$copy[1] = 'separate';
$copy[] = 'new';
var_dump(key($copy), $dense, $copy, $shared);

$lone = 'original';
$headers = ['X-Key' => 'first', '08' => 'padded', 8 => 'int', "X\0Y" => 1,
            -4 => 'negative', 'x-KEY' => &$shared, 'MiXeD' => &$lone, 'Éa' => 2];
unset($lone);
foreach ([CASE_LOWER, CASE_UPPER] as $case) {
    $folded = array_change_key_case($headers, $case);
    $folded[$case === CASE_LOWER ? 'mixed' : 'MIXED'] = 'separate';
    $folded[$case === CASE_LOWER ? 'x-key' : 'X-KEY'] = $case;
    $folded[] = 'tail';
    var_dump($folded, $headers['MiXeD'], $shared);
}

$lone = 'private';
$single = ['key' => &$lone];
unset($lone);
$merged = array_merge(['key' => 3, 'next' => 4], $single);
$merged['key'] = 9;
var_dump($single, $merged);
$alias = ['key' => &$shared];
$merged = array_merge($alias, ['other' => 2]);
$merged['key'] = 'merged';
var_dump($shared, $merged);

$base = ['first' => 1, 7 => 'remove', 'last' => 2];
unset($base[7]);
end($base);
next($base);
$overlay = ['last' => &$shared, 'new' => 'value', -3 => 1];
foreach ([array_replace($base, []), array_replace($base, $overlay),
          array_replace(['first' => 1], $overlay)] as $copy) {
    var_dump(key($copy));
    $copy['last'] = 'replaced';
    $copy[] = 'append';
    var_dump($copy, $shared, $base);
}
