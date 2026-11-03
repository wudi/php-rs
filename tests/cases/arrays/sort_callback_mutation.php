<?php
// Comparisons can run userland (__toString / comparator) that mutates the
// array. asort sorts in place, so the mutation survives (GH-16648); the user
// sorts sort a duplicate and install it regardless (php_usort).
class C {
    public function __toString(): string {
        global $arr;
        for ($i = 0; $i < 10; $i++) {
            $arr[$i] = $i;
        }
        return '3';
    }
}
$arr = ['a' => '1', '3' => new C, '2' => '2'];
asort($arr);
var_dump($arr);

$u = ['c', 'a', 'b'];
usort($u, function ($x, $y) use (&$u) {
    $u[] = 'z';
    return $x <=> $y;
});
var_export($u);
echo "\n";

$v = ['c', 'a', 'b'];
uasort($v, function ($x, $y) use (&$v) {
    $v['k'] = 'z';
    return $x <=> $y;
});
var_export($v);
echo "\n";
