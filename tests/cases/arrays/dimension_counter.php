<?php
function counters($outer, $inner, $initial) {
    $a = [$outer => [$inner => $initial, 'flag' => false]];
    $copy = $a;
    $post = $a[$outer][$inner]++;
    $pre = ++$a[$outer][$inner];
    $a[$outer]['flag'] = true;
    $saved = $a[$outer];
    $postDec = $a[$outer][$inner]--;
    $preDec = --$a[$outer][$inner];
    $a[$outer]['flag'] = 7;
    var_dump([$post, $pre, $postDec, $preDec, $copy, $saved, $a]);
}
counters('row', 'index', 3);
counters('0', '1', -5);
counters(3, '01', 0);
counters(-3, -4, '5');
counters('row', 'index', PHP_INT_MAX);
$a = [10, 20, 30];
unset($a[1]);
$a[0]++;
$before = $a[2]--;
$after = --$a[0];
var_dump($a, $before, $after);
$a = ['row' => ['n' => 1, 'flag' => true]];
foreach ($a as $k => $item) {
    $a[$k]['n']++;
    $a[$k]['flag'] = false;
    var_dump($item, $a[$k]);
}
$counter =& $a['row']['n'];
$flag =& $a['row']['flag'];
++$a['row']['n'];
$a['row']['flag'] = true;
var_dump($counter, $flag);
$row =& $a['row'];
$row['n']--;
var_dump($a);
set_error_handler(function ($level, $message) {
    echo $message, "\n";
    return true;
});
$missing = [];
++$missing['new']['n'];
$missing['new']['n']++;
var_dump($missing);
restore_error_handler();
class CounterTarget { public int $value = PHP_INT_MAX; }
$target = new CounterTarget;
$entries = ['row' => ['n' => &$target->value]];
try { ++$entries['row']['n']; } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
var_dump($target->value);

function updateUniqueRow($key) {
    $rows = [-2 => [$key => 0, 'flag' => null, 'other' => 0]];
    $sum = 0;
    for ($i = 0; $i < 4097; ++$i) {
        $sum += $rows[-2][$key]++;
        $rows[-2]['flag'] = $i;
        --$rows[-2]['other'];
    }
    var_dump($sum, $rows);
}
updateUniqueRow('01');
updateUniqueRow('-5');
