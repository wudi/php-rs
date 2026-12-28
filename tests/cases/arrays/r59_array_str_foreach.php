<?php
declare(strict_types=1);

final class Listeners {
    private array $groups = [];

    public function add(string $event, Closure $listener): void {
        $slot =& $this->groups[$event][];
        $slot = $listener;
    }

    public function dispatch(string $event): int {
        $total = 0;
        foreach ($this->groups[$event] as $listener) {
            $total += $listener();
        }
        return $total;
    }
}

$list = new Listeners;
$list->add('event', static fn() => 1);
$list->add('event', static fn() => 2);
for ($i = 0; $i < 200; ++$i) {
    $total = $list->dispatch('event');
}
var_dump($total);
$list->add('event', static function () use ($list) {
    $list->add('event', static fn() => 8);
    return 4;
});
var_dump($list->dispatch('event'), $list->dispatch('event'));

function collectSnapshot(bool $mixed): array {
    $values = [1, 2, 3];
    unset($values[1]);
    if ($mixed) $values["s\0k"] = 4;
    $last =& $values[];
    $last = 5;
    $seen = [];
    foreach ($values as $key => $value) {
        $seen[$key] = $value;
        if ($key === 0) {
            unset($values[2]);
            $last = 6;
            for ($j = 0; $j < 40; ++$j) $values[] = $j;
        }
    }
    return [$seen, $values[3], count($values)];
}

function temporaryRows(): array {
    $rows = [];
    for ($n = 1; $n <= 4; ++$n) {
        $slot =& $rows[];
        $slot = $n;
    }
    return $rows;
}

function readTemporary(): int {
    $sum = 0;
    foreach (temporaryRows() as $row) $sum += $row;
    return $sum;
}

for ($i = 0; $i < 150; ++$i) {
    $packed = collectSnapshot(false);
    $mixed = collectSnapshot(true);
    $sum = readTemporary();
}
var_dump($packed, $mixed, $sum);

function readCycle(array $snapshot, array &$owner): array {
    $seen = [];
    foreach ($snapshot as $value) {
        if ($value === 'first') {
            $owner[] = 'later';
        } else {
            $seen[] = [count($value), $value[2], count($snapshot)];
        }
    }
    return $seen;
}

for ($i = 0; $i < 100; ++$i) {
    $cycle = ['first'];
    $cycle[] =& $cycle;
    $seen = readCycle($cycle, $cycle);
    unset($cycle);
}
var_dump($seen);
gc_collect_cycles();
