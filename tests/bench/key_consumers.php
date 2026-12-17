<?php
// Vary the consumer of a resolved predicate while keeping the input stable.
$row = ['key' => null, 1 => false, '01' => true];
$key = $argv[2];
$n = 180000;
$sum = 0;
$expected = $key === 'missing' ? 0 : $n;
$mode = $argv[1];
if ($mode === 'reference') {
    $alias =& $row;
    $keyAlias =& $key;
}
$start = hrtime(true);
switch ($mode) {
    case 'assign':
        for ($i = 0; $i < $n; ++$i) {
            $test = array_key_exists($key, $row);
            $sum += $test;
        }
        break;
    case 'branch':
        for ($i = 0; $i < $n; ++$i) {
            if (array_key_exists($key, $row)) ++$sum;
        }
        break;
    case 'negative':
        for ($i = 0; $i < $n; ++$i) $sum += !array_key_exists($key, $row);
        break;
    case 'first':
        for ($i = 0; $i < $n; ++$i) $sum += array_key_exists($key, $row) && $i >= 0;
        break;
    case 'literal':
        for ($i = 0; $i < $n; ++$i) $sum += array_key_exists($key, ['key' => null, 1 => false]);
        break;
    case 'reference':
        for ($i = 0; $i < $n; ++$i) $sum += array_key_exists($keyAlias, $alias);
        break;
    case 'scalar':
        for ($i = 0; $i < $n; ++$i) $sum += is_string($key) && is_array($row);
        break;
    default:
        throw new InvalidArgumentException($mode);
}
$elapsed = hrtime(true) - $start;
if ($mode === 'negative') $expected = $n - $expected;
if ($mode === 'scalar') $expected = $n;
if ($sum !== $expected) throw new LogicException("unexpected result");
echo $sum, ' ', $elapsed / $n, "\n";
