<?php
ini_set('memory_limit', '8M');
$input = array_fill(0, 250000, 0);
array_map(null, $input, $input);
echo "not reached\n";
?>
