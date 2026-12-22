<?php
// The by-value snapshot sees the original entry. The separated empty
// array retains the next integer key, even after a previous tail removal.
function removeFirst($a) {
    $before = $a;
    foreach ($a as $k => $v) {
        unset($a[$k]);
        var_dump($k, $v, key($a), current($a));
        $a[] = 'next';
        var_dump(key($a), current($a));
        break;
    }
    var_dump($before, $a);
}
foreach ([null, false, 42, 0.5, str_repeat('x', 3)] as $v) {
    $a = [$v, 'old'];
    unset($a[1]);
    next($a);
    removeFirst($a);
}
removeFirst(explode('.', 'amount'));
removeFirst([5 => 'other']);
removeFirst(['s' => 'hash']);
$value = 'initial';
$a = [&$value];
removeFirst($a);
$value = 'changed';
var_dump($a);

// Only the converted integer key 0 can remove the packed bucket.
foreach ([0, '0', false, '00', 1] as $key) {
    $copy = $source = [7];
    unset($copy[$key]);
    $copy[] = 9;
    var_dump($source, $copy);
}
