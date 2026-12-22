<?php
function readFirst($values) {
    foreach ($values as $value) return $value;
}
function checkRoot($op) {
    $a = range(1, 64);
    unset($a[3]);
    for ($i = 0; $i < 4; $i++) {
        foreach ($a as $v) break;
        if (readFirst($a) !== 1) throw new Exception('first');
    }
    $copy = $a;
    $target = 0;
    switch ($op) {
        case 'insert': $a['ref'] =& $target; break;
        case 'replace': $a[45] =& $target; break;
        case 'foreach':
            foreach ($a as $k => &$v) {
                if ($k === 10) {
                    $target =& $v;
                    break;
                }
            }
            unset($v);
            break;
        case 'splice':
            array_splice($a, 15, 2, [&$target]);
            break;
        case 'sort':
            $a[14] =& $target;
            ksort($a);
            break;
    }
    readFirst($a);
    $target = new stdClass;
    $target->self = $target;
    $weak = WeakReference::create($target);
    unset($target);
    foreach ($a as $value) {
        gc_collect_cycles();
        break;
    }
    echo $op, ' ', $weak->get() !== null ? 'alive' : 'lost', ' ', count($copy), ' ', readFirst($copy), "\n";
    unset($a);
    gc_collect_cycles();
    var_dump($weak->get() === null);
}
foreach (['insert', 'replace', 'foreach', 'splice', 'sort'] as $op) checkRoot($op);

$a = range(1, 60);
readFirst($a);
$a[] =& $a;
foreach ($a as $x) {
    gc_collect_cycles();
    break;
}
echo count($a), ' ', count($a[60]), "\n";
unset($a);
gc_collect_cycles();
