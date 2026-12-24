<?php
// Vary which of eight yields evaluates an expression or calls a function.
function placement_leaf_before(int $count): Generator
{
    for ($base = 0; $base < $count; $base += 8) {
        $x = 7;
        yield $x + 0; yield $x; yield $x; yield $x;
        yield $x; yield $x; yield $x; yield $x;
    }
}

function placement_leaf_after(int $count): Generator
{
    for ($base = 0; $base < $count; $base += 8) {
        $x = 7;
        yield $x; yield $x + 0; yield $x; yield $x;
        yield $x; yield $x; yield $x; yield $x;
    }
}

function placement_leaf_mul_first(int $count): Generator
{
    for ($base = 0; $base < $count; $base += 8) {
        $x = 7;
        yield $x * 1; yield $x; yield $x; yield $x;
        yield $x; yield $x; yield $x; yield $x;
    }
}

function placement_leaf_mul_second(int $count): Generator
{
    for ($base = 0; $base < $count; $base += 8) {
        $x = 7;
        yield $x; yield $x * 1; yield $x; yield $x;
        yield $x; yield $x; yield $x; yield $x;
    }
}

function placement_identity(int $value): int
{
    return $value;
}

// The call needs its logical callers even when the other yields stay parked.
function placement_leaf_call_second(int $count): Generator
{
    for ($base = 0; $base < $count; $base += 8) {
        $x = 7;
        yield $x; yield placement_identity($x); yield $x; yield $x;
        yield $x; yield $x; yield $x; yield $x;
    }
}

function placement_relay(Generator $source): Generator
{
    return yield from $source;
}

$depth = max(0, (int)($argv[1] ?? 8));
$count = max(1, (int)($argv[2] ?? 512));
$placement = ($argv[3] ?? 'before') === 'after' ? 'after' : 'before';
$intervening = $argv[4] ?? 'none';
if (!in_array($intervening, ['none', 'mul-first', 'mul-second', 'call-second'], true)) {
    throw new InvalidArgumentException(
        'the fourth argument must be none, mul-first, mul-second, or call-second'
    );
}

$leaf = match ($intervening) {
    'mul-first' => placement_leaf_mul_first($count),
    'mul-second' => placement_leaf_mul_second($count),
    'call-second' => placement_leaf_call_second($count),
    default => $placement === 'before'
        ? placement_leaf_before($count)
        : placement_leaf_after($count),
};
$stream = $leaf;
for ($i = 0; $i < $depth; ++$i) $stream = placement_relay($stream);

$sum = 0;
$start = hrtime(true);
$stream->rewind();
foreach ($stream as $value) {
    $sum += $value;
}
$elapsed = hrtime(true) - $start;
$expected = $count * 7;
if ($sum !== $expected) {
    throw new LogicException("placement checksum mismatch");
}
echo $depth, ' ', $count, ' ', $placement, ' ', $intervening, ' ', $sum, ' ', $elapsed / $count, "\n";
