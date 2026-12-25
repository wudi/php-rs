<?php
// The argument expression runs between method lookup and the call. Reuse
// the same site after a throw, suspension and a change in receiver class.
class PendingReader {
    public function read(object $row, int $step = 2): int {
        if ($row->id === 81) {
            throw new RuntimeException(static::class);
        }
        if ($row->id === 94) {
            return $row->id + Fiber::suspend(static::class);
        }
        return $row->id + $step;
    }
}
class PendingChild extends PendingReader {}

function makeRow(int $id): object {
    return (object) ['id' => $id];
}

function collectRows(PendingReader $first, PendingReader $second): int {
    $sum = 0;
    for ($i = 0; $i < 120; ++$i) {
        $reader = $i < 80 ? $first : $second;
        try {
            $sum += $reader->read(makeRow($i));
        } catch (RuntimeException $e) {
            echo $e->getMessage(), " at ", $i, "\n";
        }
    }
    return $sum;
}

$reader = new PendingReader();
$child = new PendingChild();
$fiber = new Fiber('collectRows');
echo $fiber->start($reader, $child), "\n";
echo $reader->read(makeRow(4), 7), "\n";
$fiber->resume(8);
echo $fiber->getReturn(), "\n";

function pendingArray(array $value, bool $fail = false): array {
    if ($fail) throw new LogicException('array');
    $value[] = 11;
    return $value;
}

$rows = [1, 3];
for ($i = 0; $i < 120; ++$i) {
    try {
        $result = pendingArray(array_reverse($rows), $i === 102);
    } catch (LogicException $e) {
        echo $e->getMessage(), " at ", $i, "\n";
    }
}
echo json_encode([$rows, $result, pendingArray([4], false, 'extra')]), "\n";

class PendingObserver {
    public function show(int $i): int {
        if ($i === 105) {
            ob_start();
            debug_zval_dump($this);
            $dump = ob_get_clean();
            preg_match('/refcount\(\d+\)/', $dump, $counts);
            echo $counts[0], "\n";
        }
        return $i;
    }
}

$observer = new PendingObserver();
for ($i = 0; $i < 120; ++$i) {
    $value = $observer->show($i + 1);
}
echo $value, "\n";

class PendingNode {
    public function __construct(public int $id) {}
    public function parentValue(PendingNode $child, int $n): int {
        $value = $child->childValue($n);
        return $value + $this->id;
    }
    public function childValue(int $n): int {
        if ($n === 107) {
            $n += Fiber::suspend($this->id);
        }
        if ($n === 115) {
            throw new RuntimeException("inner $this->id");
        }
        return $n + $this->id;
    }
    public function __destruct() {
        echo "drop $this->id\n";
    }
}

$parent = new PendingNode(10);
$child = new PendingNode(20);
$fiber = new Fiber(static function ($outer, $inner) {
    $sum = 0;
    for ($i = 0; $i < 120; ++$i) {
        try {
            $sum += $outer->parentValue($inner, $i + 1);
        } catch (RuntimeException $e) {
            echo $e->getMessage(), " at ", $i, "\n";
        }
    }
    return $sum;
});
echo $fiber->start($parent, $child), "\n";
echo $child->parentValue($parent, 50 + $parent->id), "\n";
$fiber->resume(3);
echo $fiber->getReturn(), "\n";
unset($parent);
unset($child);
