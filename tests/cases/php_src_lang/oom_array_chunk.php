<?php
ini_set('memory_limit', '8M');
$input = array_fill(0, 250000, 0);
array_chunk($input, 1);
echo "not reached\n";
?>
