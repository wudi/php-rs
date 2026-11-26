<?php
// Index creation, independent COW ownership, growth, deletion and rebuilding.
foreach ([0, 1, 17, 129, 2048] as $count) {
    $a = [];
    for ($i = 0; $i < $count; ++$i) {
        $a["key\0$i"] = $i;
    }
    $a['anchor'] = 41;
    $ref =& $a['anchor'];
    $copy = $a;
    for ($i = 0; $i < $count + 20; ++$i) {
        $copy["grow$i"] = -$i;
    }
    for ($i = 0; $i < $count; $i += 2) {
        unset($copy["key\0$i"]);
    }
    $ref = 42;
    echo $count, ':', count($a), ':', count($copy), ':', $copy['anchor'], ':', array_sum($copy), "\n";
    $copy[29] = 'number';
    $copy[91] = 'last';
    echo 'shift:', json_encode(array_shift($copy)), ':', count($copy), "\n";
    $removed = array_splice($copy, 1, 3, ['splice']);
    echo 'splice:', count($removed), ':', count($copy), ':', json_encode(array_slice($copy, -3, 3, true)), "\n";
    unset($a, $copy, $ref, $removed);
}
$a = ['first' => 1, 'second' => 2, 'third' => 3, 'fourth' => 4];
foreach ($a as $key => &$value) {
    echo $key, ':', $value, "\n";
    if ($key === 'first') {
        array_shift($a);
        $a['fifth'] = 5;
    }
}
unset($value, $a);
// Mixed nested tables exercise index release before iterative child teardown.
$a = null;
for ($i = 0; $i < 50000; ++$i) {
    $a = ['nested' => $a];
}
unset($a);
echo "nested released\n";
