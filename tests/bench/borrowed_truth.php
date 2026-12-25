<?php
function truthLoop($mode, $values, $n) {
    $sum = 0;
    switch ($mode) {
        case 'choose':
            for ($i = 0; $i < $n; ++$i) {
                $value = $values[$i & 1];
                $sum += strlen($value ?: 'abc');
            }
            break;
        case 'temporary':
            for ($i = 0; $i < $n; ++$i) {
                $sum += strlen($values[$i & 1] ?: 'abc');
            }
            break;
        case 'nullish':
            for ($i = 0; $i < $n; ++$i) {
                $sum += strlen($values[$i & 1] ?? 'abc');
            }
            break;
        default:
            for ($i = 0; $i < $n; ++$i) {
                switch (true) {
                    case $values[$i & 1]: $sum += 2; break;
                    default: $sum += 3;
                }
            }
    }
    return $sum;
}
$mode = $argv[1];
$values = match ($mode) {
    'integer' => [0, -1],
    'boolean' => [false, true],
    'nullish' => [null, 'ab'],
    default => ['0', 'ab'],
};
for ($i = 0; $i < 100; ++$i) truthLoop($mode, $values, 4);
$n = 200000;
$t = hrtime(true);
$sum = truthLoop($mode, $values, $n);
$elapsed = hrtime(true) - $t;
if ($sum !== 5 * intdiv($n, 2)) throw new LogicException('Wrong result');
echo $sum, ' ', $elapsed / $n, "\n";
