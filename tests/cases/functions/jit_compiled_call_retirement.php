<?php
declare(strict_types=1);

class Batch {
    public function __construct(private int $offset) {}

    public function apply($values, int $step, bool $alias = false) {
        if ($alias) $ref =& $values;
        // The outer call stays pending through two successive callback calls.
        return array_merge(
            array_map(fn($v) => $this->adjust($v, $step), $values),
            array_map(static fn($v) => $v + $step, array_values($values))
        );
    }

    private function adjust(int $value, int $step) {
        if ($value < 0) throw new DomainException("negative $value");
        return $this->offset + $value + $step;
    }

    public function select($first, $second) {
        static $count = 0;
        ++$count;
        return $second ?? $first;
    }

    public function forward($first, $second) {
        return $this->select($first, $second);
    }
}

class Token {
    public function __construct(private string $name, private Batch $batch) {}
    public function __destruct() {
        // Reenter the same hot sites while the caller still owns its result.
        if ($this->name === '') return;
        echo $this->name, ' ', implode(',', $this->batch->apply([1], 2)), "\n";
    }
}

function runBatch(Batch $batch, $items, $step) {
    $rows = $batch->apply($items, $step);
    return $batch->forward($items, $rows);
}

function takeSecond(Batch $batch, $keep, $name) {
    return $batch->select(new Token($name, $batch), $keep);
}

$batch = new Batch(10);
for ($i = 0; $i < 220; ++$i) {
    $last = runBatch($batch, [$i, 5], 3);
    $empty = $batch->forward(null, null);
    takeSecond($batch, $last, '');
}
var_dump($last, $empty, $batch->apply([4, 6], 1, true));

foreach ([[2, -3], null, [8]] as $items) {
    try {
        var_dump(runBatch($batch, $items, 7));
    } catch (DomainException | TypeError $e) {
        echo $e::class, "\n";
    }
}

$keep = new Token('kept', $batch);
$weak = WeakReference::create($keep);
$result = takeSecond($batch, $keep, 'released');
unset($keep);
var_dump($weak->get() === $result);
unset($result);
var_dump($weak->get(), runBatch($batch, [9], 1));
