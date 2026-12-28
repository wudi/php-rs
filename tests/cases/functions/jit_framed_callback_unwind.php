<?php
declare(strict_types=1);

class Ledger {
    public int $last = 0;
    public int $finished = 0;
    public array $adjustments = ['one' => 3, 'two' => null];

    function setLast(int $value): static {
        $this->last = $value;
        return $this;
    }

    function record(string $key, int $value): int {
        static $visits = 0;
        ++$visits;
        if (isset($this->adjustments[$key])) {
            $value += $this->adjustments[$key];
        }
        if ($value < 0) {
            throw new DomainException(static::class . ":$key:$visits");
        }
        return $this->setLast($value)->last;
    }

    function batch(array $rows, int $offset): array {
        try {
            return array_map(function ($row) use ($offset) {
                return $this->record($row['key'], $row['amount'] + $offset);
            }, array_values($rows));
        } finally {
            ++$this->finished;
        }
    }
}

class ChildLedger extends Ledger {}

function walk(Ledger $ledger, iterable $groups, int $offset): array {
    $out = [];
    foreach ($groups as $key => $rows) {
        $amounts = $ledger->batch($rows, $offset);
        $out[$key] = array_map(static fn($n) => $n + $offset, $amounts);
    }
    return $out;
}

$ledger = new Ledger;
$first = ['a' => ['key' => 'one', 'amount' => 2]];
$second = [['key' => 'two', 'amount' => 5], ['key' => 'three', 'amount' => 8]];
$groups = ['01' => $first, 3 => [], 9 => &$second];
unset($groups[3]);
$iterator = new ArrayIterator($groups);
for ($i = 0; $i < 180; ++$i) {
    $array = walk($ledger, $groups, $i);
    $spl = walk($ledger, $iterator, $i);
}
var_dump($array, $spl, $iterator->valid(), $ledger->finished);

// Unwinding the callback and builtin must leave the iterator on the
// failed group and keep the property reference live.
$alias =& $ledger->last;
$second[1]['amount'] = -10;
try {
    walk($ledger, $iterator, 1);
} catch (DomainException $e) {
    echo $e->getMessage(), "\n";
    foreach ($e->getTrace() as $frame) {
        $name = $frame['function'];
        echo str_starts_with($name, '{closure') ? 'callback' : $name, "\n";
    }
    var_dump($iterator->key(), $alias, $ledger->finished);
}
$ledger->adjustments['three'] = 11;
var_dump(walk($ledger, $iterator, 0), $alias, $ledger->finished);
try {
    walk(new ChildLedger, $groups, 0);
} catch (DomainException $e) {
    echo $e->getMessage(), "\n";
}
