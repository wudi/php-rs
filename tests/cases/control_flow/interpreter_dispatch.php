<?php
function accumulate($limit) {
    $sum = 0;
    for ($i = 0; $i < $limit; ++$i) $sum += $i;
    return $sum;
}

function maskValue($value, $mask) {
    return ($value & $mask) ^ ($value | $mask);
}

$rows = [[3, 7], [11, 13]];
$sum = 0;
for ($i = 0; $i <= 4096; ++$i) {
    $row = $rows[$i & 1];
    $sum += $row[($i >> 1) & 1] + accumulate($i & 7);
}
$row[0] = 42;
var_dump($sum, $rows[0][0], $row[0]);
var_dump(maskValue(23, 5), bin2hex(maskValue("abc", "123")));
var_dump(accumulate(1.5), accumulate("4"));
for ($i = 9007199254740992; $i < 9007199254740995; ++$i) echo $i, "\n";

$limit = 10;
$alias =& $limit;
try {
    for ($i = 0; $i < $limit; ++$i) {
        if ($i === 2) $alias = 3;
    }
    echo $i, "\n";
    maskValue([], 1);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
} finally {
    echo "finally\n";
}
register_shutdown_function(function () use ($i) { echo "shutdown $i\n"; });
return 17;
echo "unreachable\n";
