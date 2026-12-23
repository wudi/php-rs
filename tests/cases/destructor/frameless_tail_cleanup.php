<?php
// Leave successively shorter empty tails, then reuse the same frame space.
final class TailOwner {
    public function __construct(public string $name, public bool $fail = false) {}
    public function __destruct() {
        echo "drop $this->name\n";
        if ($this->fail) {
            throw new Exception($this->name);
        }
    }
}

function shortPath($first, $second, $level) {
    if (!$level) {
        return 10;
    }
    $a = 1; $b = 2; $c = 3; $d = 4;
    $middle = $second;
    if ($level === 1) {
        return $a + $d;
    }
    $e = 5; $f = 6; $g = 7; $h = 8;
    $i = 9; $j = 10; $k = 11; $l = 12;
    $last = $first;
    return $last;
}

for ($i = 0; $i < 500; ++$i) {
    shortPath('a', 'b', $i % 3);
}
foreach ([0, 1, 2, 0] as $level) {
    $result = shortPath(new TailOwner('first'), new TailOwner('second'), $level);
    echo is_object($result) ? $result->name : $result, "\n";
    unset($result);
}
try {
    shortPath(new TailOwner('throw', true), new TailOwner('other'), 1);
} catch (Exception $error) {
    echo 'caught ', $error->getMessage(), "\n";
}
var_dump(shortPath('again', [], 0), shortPath('again', [], 2));

// Warm the all-empty return before exercising a live tail.
final class EmptyTail {
    public array $items = [];
    public function probe() {
        if (count($this->items) === 0) {
            return 0;
        }
        $a = 1; $b = 2; $c = 3; $d = 4;
        $e = 5; $f = 6; $g = 7; $h = 8;
        $i = 9; $j = 10; $k = 11;
        $last = $this->items;
        return $last;
    }
}
$probe = new EmptyTail;
for ($i = 0; $i < 500; ++$i) {
    $probe->probe();
}
$probe->items = [42];
var_dump($probe->probe());
$probe->items = [];
var_dump($probe->probe());
