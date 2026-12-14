<?php
function overwrite(&$values, $key, $value) {
    $values[$key] = $value;
}
$values = [10, 20, 30];
next($values);
$copy = $values;
foreach (['0', 1, 2, -1, '01', 'x', 'y'] as $key) {
    overwrite($values, $key, 4);
    overwrite($values, $key, null);
    $values[$key] = true;
    $values[$key] = 2.5;
}
var_dump($copy, $values, key($values));
$ref =& $values[0];
$values['0'] = 7;
var_dump($ref);
unset($values[1]);
$values[1] = 5;
$values[] = 9;
foreach ($values as $key => $value) {
    $values[$key] = $key === 1 ? 6 : 11;
    echo "$key=$value\n";
}
var_dump($values);
$alias =& $values;
$alias['x'] = 3;
$alias['x'] = 8;
var_dump($values['x']);
$local = [0, 1, 2];
for ($i = 0; $i < 5; ++$i) {
    $local[$i % 3] = $i + 2;
    $local[1] = $i;
}
var_dump($local);
class BucketDrop {
    public function __destruct() {
        global $local;
        echo "drop ", $local[1], "\n";
        $local[1] = 12;
    }
}
$local[1] = new BucketDrop;
$local[1] = 9;
var_dump($local);
