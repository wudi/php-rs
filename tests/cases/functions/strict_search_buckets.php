<?php
function checkSearch($needle, $haystack) {
    return [in_array($needle, $haystack, true), array_search($needle, $haystack, true)];
}

$binary = str_repeat("x\0", 40) . "\xff";
$copy = hex2bin(bin2hex($binary));
$object = new stdClass;
$live = $copy;
$number = PHP_INT_MAX;
$list = ['gone', "x\0", &$live, $binary, &$number, 0, false, null, $object, NAN, -0.0];
unset($list[0]);
$hash = ['gone' => 1, '00' => &$live, -7 => &$number, 'later' => $binary, 'obj' => $object];
unset($hash['gone']);

for ($i = 0; $i < 64; ++$i) {
    $packedHit = checkSearch($binary, $list);
    $keyHit = checkSearch($binary, $hash);
}
var_dump($packedHit, $keyHit);
foreach ([$copy, $binary . "\0", 'gone', PHP_INT_MAX, (string) PHP_INT_MAX, 0, 0.0, false,
          null, NAN, $object, clone $object, []] as $needle) {
    var_dump(checkSearch($needle, $list), checkSearch($needle, $hash));
}
$live = false;
$number = PHP_INT_MIN;
foreach ([$copy, false, PHP_INT_MIN, PHP_INT_MAX] as $needle) {
    var_dump(checkSearch($needle, $list), checkSearch($needle, $hash));
}
var_dump(checkSearch(0, [0, '0']), checkSearch('', []), checkSearch([], [false, []]));
