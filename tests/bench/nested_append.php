<?php
// Time construction and replacement. Check all values and keys outside the loop.
final class NestedAppendBox { public array $items = []; }
[, $mode, $size] = $argv;
$size = (int) $size;
$rounds = intdiv(131072, $size);
$values = range(1, $size);
if ($mode === 'row') {
    $values = array_map(fn($v) => ['id' => $v, 'key' => $v % 3], $values);
}
$key = $mode === 'string' ? 'tier' : 0;
$start = hrtime(true);
for ($i = 0; $i < $rounds; ++$i) {
    $result = [$key => []];
    switch ($mode) {
        case 'index': case 'row':
            foreach ($values as $v) $result[0][] = $v;
            break;
        case 'variable': case 'string':
            foreach ($values as $v) $result[$key][] = $v;
            break;
        case 'temporary':
            foreach ($values as $v) $result[0][] = [$v];
            break;
        case 'shared':
            $alias =& $result[0];
            foreach ($values as $v) $result[0][] = $v;
            unset($alias);
            break;
        case 'declared':
            $box = new NestedAppendBox();
            foreach ($values as $v) $box->items[] = $v;
            break;
        case 'local':
            $result = [];
            foreach ($values as $v) $result[] = $v;
            break;
        default:
            throw new InvalidArgumentException($mode);
    }
}
$elapsed = hrtime(true) - $start;
$actual = match ($mode) {
    'local' => $result,
    'declared' => $box->items,
    default => $result[$key],
};
$expected = $mode === 'temporary' ? array_map(fn($v) => [$v], $values) : $values;
if ($actual !== $expected) throw new LogicException($mode);
echo hash('sha256', serialize($actual)), ' ', $elapsed / ($size * $rounds), "\n";
