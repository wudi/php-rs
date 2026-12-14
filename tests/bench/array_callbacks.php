<?php
// iters: 128000
$mode = $argv[1] ?? 'filter';
$source = range(1, 128);
$even = static fn($value) => ($value & 1) === 0;
$add = static fn($carry, $value) => $carry + $value;
$none = static fn($value, $key) => $value === $key;
$compare = static fn($a, $b) => $b <=> $a;
$n = 1000;
$start = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    switch ($mode) {
        case 'filter': $out = array_filter($source, $even); break;
        case 'extra': $out = array_filter($source, $even, ARRAY_FILTER_USE_BOTH); break;
        case 'reduce': $out = array_reduce($source, $add, 0); break;
        case 'find': $out = array_find($source, $none); break;
        case 'sort':
            $out = $source;
            usort($out, $compare);
            break;
        default: throw new InvalidArgumentException($mode);
    }
}
$elapsed = hrtime(true) - $start;
$expected = match ($mode) {
    'filter', 'extra' => array_combine(range(1, 127, 2), range(2, 128, 2)),
    'reduce' => 8256,
    'find' => null,
    'sort' => range(128, 1),
};
if ($out !== $expected) throw new LogicException('Unexpected callback result');
echo $elapsed / ($n * count($source)), "\n";
