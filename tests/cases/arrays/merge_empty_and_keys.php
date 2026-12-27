<?php
function check(array $a) {
    foreach ([array_merge([], $a), array_merge($a, [])] as $merged) {
        var_dump($merged, current($merged), key($merged));
        $merged[] = 'appended';
        var_dump(array_keys($merged), $a);
    }
}
check([]);
$a = ['a', 'b', 'c'];
next($a);
check($a);
unset($a[2]);
check($a);
unset($a[0]);
check($a);
check([3 => 'three', 0 => 'zero']);
$a = ['x' => 1, 8 => 'delete', 'y' => 2];
unset($a[8]);
next($a);
check($a);
check(['x' => 1, 0 => 2]);
$x = 10;
$a = ['x' => &$x];
$b = array_merge([], $a);
$b['x'] = 11;
var_dump($x, $a, $b);
unset($x, $b);
$b = array_merge($a, []);
var_dump(ReflectionReference::fromArrayElement($a, 'x') !== null,
    ReflectionReference::fromArrayElement($b, 'x') !== null);
$b['x'] = 12;
var_dump($a, $b);
$a = [1, 2, 3, 2];
unset($a[1]);
var_dump(array_keys($a), array_keys($a, 2), array_keys($a, '2', true));
var_dump(array_merge([4 => 'a', 'x' => 1], ['x' => 2, 9 => 'b']));
var_dump(count(array_keys(range(1, 4096))), count(array_merge(range(1, 2048), range(1, 2048))));

$a = ['x' => 1, 'y' => 2];
next($a);
foreach ([array_merge([], $a), array_merge($a, [])] as $b) {
    var_dump(current($b), key($b));
    $b['x'] = 9;
    var_dump($a, $b);
}
$x = 1;
$a = ['x' => &$x];
$c = $a;
$b = array_merge([], $a);
$b['x'] = 2;
var_dump($x, $a, $b, $c);

$shared = 'shared';
$lone = 'lone';
$left = ['remove', &$shared, &$lone, 'tail'];
unset($left[0], $lone);
$right = [1, 2, 3];
unset($right[1]);
for ($i = 0; $i < 128; ++$i) {
    $merged = array_merge($left, $right);
}
$merged[0] = 'updated';
$merged[1] = 'copy';
$merged[] = 'appended';
var_dump($left, $merged, $shared, array_merge($left, ['k' => 1], $right, ['k' => 2]));
