<?php
class CursorOwner {
    public function __construct(public string $id) {}
    public function __destruct() { echo "drop $this->id\n"; }
}

function valuesForLoop() {
    try {
        yield 'a' => 2;
        yield 'b' => 3;
    } finally {
        echo "close\n";
    }
}

// Leave a mix of shared and final owners just before unused temporaries.
// A later call reuses the reservation after both normal and exceptional exits.
function visitFrame($flag, $text, $copy, $rows, $alias, $owner) {
    if ($flag === 0) return strlen($text) + count($rows);
    $local = new CursorOwner('local');
    foreach (valuesForLoop() as $key => $value) {
        foreach ($rows as $row) {
            if ($flag === 1) break 2;
            if ($flag === 2) throw new Exception($key);
            $alias[] = $row + $value;
        }
    }
    foreach ($alias as &$value) $value++;
    unset($value);
    return [$owner->id, $copy === $text, $rows, $alias];
}

class Visit {
    public int $count = 0;
    public function __construct(array $rows, bool $early) {
        if ($early) return;
        foreach ($rows as $row) $this->count += $row;
    }
}
foreach ([0, 1, 2, 3, 0] as $flag) {
    $text = str_repeat('x', 20 + $flag);
    $rows = [2, 4];
    try {
        var_dump(visitFrame($flag, $text, $text, $rows, $rows, new CursorOwner("arg$flag")));
    } catch (Exception $e) {
        echo "caught ", $e->getMessage(), "\n";
    }
}
$total = 0;
for ($i = 0; $i < 128; ++$i) {
    $total += (new Visit([$i, 1], $i % 2 === 0))->count;
}
var_dump($total);
