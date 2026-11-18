<?php
$count = 200;
$declarations = '';
for ($i = 0; $i < $count; ++$i) {
    $declarations .= 'function leaf_' . $i . '($value) { return $value + ' . $i . '; }';
}
eval($declarations);

$sum = 0;
for ($i = 0; $i < $count; ++$i) {
    $sum += ('leaf_' . $i)(2);
}
if ($sum !== 20300) {
    exit(1);
}
echo $sum, "\n";
