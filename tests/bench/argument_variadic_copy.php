<?php
// iters: 10000
function owned_variadic_benchmark(...$values) { return count($values); }

$width = (int)($argv[1] ?? 32);
if ($width < 0 || $width > 1024) throw new InvalidArgumentException('width');
$values = $width ? range(0, $width - 1) : [];
if (owned_variadic_benchmark(...$values) !== $width) {
    throw new LogicException('Unexpected variadic argument count');
}
$n = 10000;
$t = hrtime(true);
for ($i = 0; $i < $n; ++$i) owned_variadic_benchmark(...$values);
echo (hrtime(true) - $t) / $n, "\n";
