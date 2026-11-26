<?php
foreach ([0, 1, 7, 8, 17, 129] as $count) {
    $cell = 'original';
    $values = [];
    for ($i = 0; $i < $count; ++$i) $values[] = $i;
    $alias = $values;
    for ($i = 0; $i < $count; $i += 2) unset($values[$i]);
    $values["named\0key"] = 'mixed';
    $values['reference'] =& $cell;
    $copy = $values;
    array_unshift($values, 'front');
    $removed = array_splice($values, 1, 3, ['replacement', 'tail']);
    $cell = 'changed';
    echo $count, ':', json_encode([$values, $removed, $copy, $alias]), "\n";
    $shuffled = array_values($alias);
    shuffle($shuffled);
    sort($shuffled, SORT_NUMERIC);
    echo json_encode($shuffled), "\n";
    unset($values, $removed, $copy, $alias, $cell, $shuffled);
}
$values = range(0, 63);
$seen = [];
foreach ($values as &$value) {
    $seen[] = $value;
    if ($value === 0) {
        for ($i = 1; $i < 48; ++$i) unset($values[$i]);
        $values['switch'] = 100;
        $values[] = 101;
    }
}
unset($value);
echo json_encode([$seen, $values]), "\n";
$deep = [];
for ($i = 0; $i < 50000; ++$i) $deep = [$deep];
unset($deep);
echo "deep released\n";
