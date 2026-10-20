<?php
$ao = new ArrayObject(["x" => 10, "y" => 20]);
foreach ($ao as $k => $v) {
    echo "$k=$v ";
}
echo "\n";
$ai = new ArrayIterator([1, 2, 3]);
foreach ($ai as $k => $v) {
    echo "$k=$v ";
}
echo "\n";
echo count($ai), "\n";
