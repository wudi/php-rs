<?php
function appendBatch($kind, $piece, $obj, $n) {
    $s = '';
    switch ($kind) {
        case 'literal':
            for ($i = 0; $i < $n; ++$i) $s .= "ab";
            break;
        case 'local':
            for ($i = 0; $i < $n; ++$i) $s .= $piece;
            break;
        case 'property':
            for ($i = 0; $i < $n; ++$i) $s .= $obj->value;
            break;
        case 'byte':
            for ($i = 0; $i < $n; ++$i) $s .= $piece[$i & 1];
            break;
        case 'slice':
            for ($i = 0; $i < $n; ++$i) $s .= substr($piece, 1);
            break;
        case 'shared':
            for ($i = 0; $i < $n; ++$i) {
                $old = $s;
                $s .= $piece;
            }
            break;
        case 'reference':
            $alias =& $s;
            for ($i = 0; $i < $n; ++$i) $s .= $piece;
            break;
        case 'number':
            for ($i = 0; $i < $n; ++$i) $s .= $i;
            break;
        default: throw new LogicException();
    }
    return $s;
}
$kind = $argv[1];
$piece = "a\0b";
$obj = (object)['value' => $piece];
$n = 128;
for ($i = 0; $i < 100; ++$i) appendBatch($kind, $piece, $obj, 8);
$rounds = 800;
$start = hrtime(true);
$sum = 0;
for ($i = 0; $i < $rounds; ++$i) {
    $output = appendBatch($kind, $piece, $obj, $n);
    $sum += strlen($output);
}
$elapsed = hrtime(true) - $start;
echo $sum, '-', md5($output), ' ', $elapsed / ($rounds * $n), "\n";
