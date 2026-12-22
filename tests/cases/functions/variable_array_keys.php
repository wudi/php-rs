<?php
function readKey($row, $key) {
    $found = array_key_exists($key, $row);
    return [$found, $row[$key] ?? 'absent', $found ? $row[$key] : 'missing'];
}
$row = ['first' => 1, 'gap' => 2, 'next' => null, "a\0b" => [3], '07' => 'leading', 7 => 'int', -3 => 'negative'];
unset($row['gap']);
foreach (['first','first','first','first','next','gap',"a\0b",'07','7',7,'-3',-3,'missing'] as $key) {
    var_dump(readKey($row, $key));
}
$copy = $row;
$alias =& $row['first'];
$alias = 'updated';
var_dump(readKey($row, 'first'), readKey($copy, 'first'));
foreach ($row as $key => $value) echo bin2hex((string)$key), "\n";
