<?php
// Keep the number of values constant while varying the first operation on resume.
function readItem(int $item): int { return $item; }
function calls(int $count): Generator {
    for ($i = 0; $i < $count; $i += 4) {
        yield readItem($i);
        yield readItem($i + 1);
        yield readItem($i + 2);
        yield readItem($i + 3);
    }
}
function offsets(int $count): Generator {
    $a = [0, 1, 2, 3];
    for ($i = 0; $i < $count; $i += 4) {
        yield $a[0];
        yield $a[1];
        yield $a[2];
        yield $a[3];
    }
}
function literals(int $count): Generator {
    for ($i = 0; $i < $count; $i += 4) {
        yield 0;
        yield 1;
        yield 2;
        yield 3;
    }
}
function relay(Generator $it): Generator { return yield from $it; }
$count = 32768;
$depth = (int) $argv[2];
$it = match ($argv[1]) {
    'call' => calls($count),
    'offset' => offsets($count),
    'plain' => literals($count),
};
for ($i = 0; $i < $depth; ++$i) $it = relay($it);
$sum = 0;
$start = hrtime(true);
foreach ($it as $value) $sum += $value;
$elapsed = hrtime(true) - $start;
if ($sum !== ($argv[1] === 'call' ? intdiv($count * ($count - 1), 2) : 3 * intdiv($count, 2))) {
    throw new LogicException();
}
echo $sum, ' ', $elapsed / $count, "\n";
