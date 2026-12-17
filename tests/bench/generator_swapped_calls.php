<?php
// Isolate the VM generator shortcut invalidation described in
// docs/generator-performance-investigation.md.  The read and swap paths are
// separate functions so the timed loops contain no mode branch.
function swapped_leaf(array $items): Generator
{
    yield from $items;
}

function swapped_relay(Generator $source): Generator
{
    return yield from $source;
}

function swapped_control(int $count): Generator
{
    for ($i = 0; $i < $count; ++$i) {
        yield $i;
    }
}

function swapped_stream(array $items, int $depth): Generator
{
    $stream = swapped_leaf($items);
    for ($i = 0; $i < $depth; ++$i) {
        $stream = swapped_relay($stream);
    }
    return yield from $stream;
}

function swapped_read(array $items, int $depth): array
{
    $count = count($items);
    $stream = swapped_stream($items, $depth);
    $p = swapped_control($count);
    $b = swapped_control($count);
    $stream->rewind();
    $p->rewind();
    $b->rewind();
    $sum = 0;
    $last = null;
    $start = hrtime(true);
    foreach ($stream as $value) {
        $sum += $value;
        $last = $value;
        $p->current();
    }
    foreach ($items as $_) {
        $b->next();
    }
    $elapsed = hrtime(true) - $start;
    return [$sum, $last, $b->valid(), $p->current(), $elapsed];
}

function swapped_swap(array $items, int $depth): array
{
    $count = count($items);
    $stream = swapped_stream($items, $depth);
    $p = swapped_control($count);
    $b = swapped_control($count);
    $stream->rewind();
    $p->rewind();
    $b->rewind();
    $sum = 0;
    $last = null;
    $start = hrtime(true);
    foreach ($stream as $value) {
        $sum += $value;
        $last = $value;
        $b->next();
    }
    foreach ($items as $_) {
        $p->current();
    }
    $elapsed = hrtime(true) - $start;
    return [$sum, $last, $b->valid(), $p->current(), $elapsed];
}

$depth = max(0, (int) ($argv[1] ?? 8));
$count = max(1, (int) ($argv[2] ?? 512));
$mode = ($argv[3] ?? 'read') === 'swap' ? 'swap' : 'read';
$items = range(0, 8191);
if ($count !== 8192) {
    $items = range(0, $count - 1);
}
$result = $mode === 'swap' ? swapped_swap($items, $depth) : swapped_read($items, $depth);
[$sum, $last, $bValid, $pCurrent, $elapsed] = $result;
$expected = array_sum($items);
if ($sum !== $expected || $last !== $items[$count - 1] || $bValid || $pCurrent !== 0) {
    throw new LogicException('swapped call checksum mismatch');
}
echo $depth, ' ', $count, ' ', $mode, ' ', $sum, ' ', $last, ' ', $bValid ? 1 : 0, ' ', $pCurrent, ' ',
    $elapsed / $count, "\n";
