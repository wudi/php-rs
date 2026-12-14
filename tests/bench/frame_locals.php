<?php
// iters: 40000
// The first argument is pending while the caller computes the second.
// Build the function once, outside the measured loop.
$mode = $argv[1] ?? 'sparse';
$width = (int)($argv[2] ?? 64);
if ($width < 1 || $width > 1024) throw new InvalidArgumentException('width');
$mask = match ($mode) {
    'sparse' => 63,
    'dense', 'strings', 'arrays', 'objects' => 0,
    default => throw new InvalidArgumentException($mode),
};
$body = '';
for ($i = 0; $i < $width; ++$i) {
    $last = '$x' . $i;
    $body .= $last . ' = $value;';
}
$probe = eval('return static function ($value, $fill) { if ($fill) { ' .
    $body . ' } return ' . $last . ' ?? null; };');
$value = match ($mode) {
    'strings' => str_repeat('v', 32),
    'arrays' => [1, 2, 3],
    'objects' => new stdClass,
    default => 73,
};
$n = 40000;
$sum = 0;
$start = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    $sum += $probe($value, ($i & $mask) === 0) === $value;
}
$elapsed = hrtime(true) - $start;
if ($sum !== intdiv($n, $mask + 1)) throw new LogicException('Unexpected local value');
echo $elapsed / $n, "\n";
