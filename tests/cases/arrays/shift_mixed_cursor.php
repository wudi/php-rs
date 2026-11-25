<?php
$a = ['a' => 1, 'b' => 2, 'c' => 3];
foreach ($a as $key => &$value) {
    echo "$key:$value ";
    if ($key === 'b') array_shift($a);
}
echo "\n";
