<?php
declare(strict_types=1);

class PairItem {
    public function __construct(public int $n) {}
    public function read(): int { return $this->n; }
}
class PairOverride extends PairItem {
    public function read(): int { return -$this->n; }
}

// The static local keeps this loop in a real frame. Exercise the getter
// immediately after the two writes, including changes of receiver class.
function pairs(iterable $items, bool $link = false): array {
    static $calls = 0;
    ++$calls;
    $key = str_repeat('x', 19);
    if ($link) $alias =& $key;
    $seen = [];
    foreach ($items as $key => $value) {
        $number = $value->read();
        $seen[] = [$key, $number];
    }
    return [$seen, $key, $alias ?? null];
}

function changingKeys(iterable $items): array {
    static $calls = 0;
    ++$calls;
    $seen = [];
    foreach ($items as $key => $value) {
        $seen[] = [$key, $value];
        if (count($seen) === 1) $bound =& $key;
    }
    return [$seen, $bound ?? null];
}

$one = new PairItem(1);
$rows = ['first' => &$one, 8 => new PairItem(2), "a\0b" => new PairOverride(3)];
unset($rows[8]);
$rows[-3] = new PairItem(4);
$iterator = new ArrayIterator($rows);
for ($i = 0; $i < 180; ++$i) {
    $a = pairs($rows);
    $b = pairs($iterator);
    changingKeys([4, 5, 6]);
}
var_dump($a, $b, pairs($iterator, true), pairs([]));
$one = new PairOverride(9);
var_dump(pairs($rows), changingKeys(new ArrayIterator(['03' => 1, 7 => 2, 'end' => 3])));

class TracePairs extends ArrayIterator {
    public function key(): mixed {
        echo 'key ', parent::key(), "\n";
        if (parent::key() === 1) throw new Exception('stop');
        return parent::key();
    }
}
try {
    pairs(new TracePairs([new PairItem(5), new PairItem(6)]));
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}
var_dump(pairs([new PairItem(7)]));
