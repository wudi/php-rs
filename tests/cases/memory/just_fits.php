<?php
// The huge-mapping request is page aligned: 6291000 bytes rounds to 6291456
// and fits the 8M limit, 6291456 rounds to 6307840 and does not.
ini_set('memory_limit', '8M');
$a = str_repeat("x", 6291000);
echo strlen($a), "\n";
unset($a);
$b = str_repeat("x", 6291456);
echo "unreachable\n";
