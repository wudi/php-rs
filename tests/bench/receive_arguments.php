<?php
// Exercise the same parameter with and without a caller-owned reference.
function optionalArray(int $n, ?array &$out = null): int {
    return $n + 1;
}
function requiredInt(int &$n): int {
    return $n + 1;
}
function scalarDefault(int $n, int $step = 1): int {
    return $n + $step;
}
class Step {
    const ONE = 1;
}
function deferredStep(int $n, int $step = Step::ONE): int {
    return $n + $step;
}

$n = 160000;
$sum = 0;
$out = [];
$v = 7;
$start = hrtime(true);
switch ($argv[1]) {
    case 'missing':
        for ($i = 0; $i < $n; ++$i) $sum += optionalArray($v);
        break;
    case 'array':
        for ($i = 0; $i < $n; ++$i) $sum += optionalArray($v, $out);
        break;
    case 'integer':
        for ($i = 0; $i < $n; ++$i) $sum += requiredInt($v);
        break;
    case 'coerce':
        for ($i = 0; $i < $n; ++$i) {
            $text = '7';
            $sum += requiredInt($text);
        }
        break;
    case 'supplied':
        for ($i = 0; $i < $n; ++$i) $sum += deferredStep($v, 1);
        break;
    case 'deferred':
        for ($i = 0; $i < $n; ++$i) $sum += deferredStep($v);
        break;
    case 'literal':
        for ($i = 0; $i < $n; ++$i) $sum += scalarDefault($v);
        break;
}
$elapsed = hrtime(true) - $start;
if ($sum !== $n * 8 || $out !== [] || ($argv[1] === 'coerce' && $text !== 7)) {
    throw new LogicException('Unexpected argument result');
}
echo $sum, ' ', $elapsed / $n, "\n";
