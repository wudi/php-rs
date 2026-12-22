<?php
// A live foreach snapshot retains deleted keys while the new table compacts.
$shared = 7;
$values = ['first' => 1, 'shared' => &$shared, 'middle' => 3, 'last' => 4];
unset($values['middle']);
next($values);
$seen = [];
foreach ($values as $key => $value) {
    $seen[$key] = $value;
    if ($key === 'first') {
        unset($values['first']);
        $values['first'] = 10;
        $values['shared']++;
        for ($i = 0; $i < 96; ++$i) {
            $values['sku.' . $i] = $i;
            if ($i >= 4) {
                unset($values['sku.' . ($i - 4)]);
            }
        }
    }
}
var_dump($seen, $shared, key($values), current($values), $values);
for ($i = 0; $i < 300; ++$i) {
    foreach ($values as $old => $price) {
        unset($values[$old]);
        $values['new.' . $i] = $price + 1;
        break;
    }
}
var_dump(array_keys($values), array_sum($values), $shared);
