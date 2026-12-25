<?php
// A warmed wrapper must retain the builtin frame in the allocation error.
ini_set('memory_limit', '6M');
function decodeLargeKey($s) { return rawurldecode($s); }
for ($i = 0; $i < 120; ++$i) decodeLargeKey('small');
$key = str_repeat('x', 3500000);
echo strlen(decodeLargeKey($key)), "\n";
