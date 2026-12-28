<?php
final class IterSource implements IteratorAggregate {
    public int $calls = 0;
    public bool $fail = false;
    public function __construct(public Traversable $source) {}
    public function getIterator(): Traversable {
        ++$this->calls;
        if ($this->fail) throw new RuntimeException('reset');
        return $this->source;
    }
}

class CustomCursor extends ArrayIterator {
    public int $rewinds = 0;
    public function rewind(): void {
        ++$this->rewinds;
        parent::rewind();
    }
}

function readRows(iterable $rows, bool $stop = false): string {
    $out = '';
    foreach ($rows as $key => $value) {
        $out .= "$key=$value ";
        if ($stop) break;
    }
    return $out;
}

$data = ['a' => 1, 'hole' => 2, 8 => 3];
unset($data['hole']);
$cursor = new ArrayIterator($data);
$inner = new IterSource($cursor);
$outer = new IterSource($inner);
for ($i = 0; $i < 100; ++$i) {
    readRows($data);
    readRows($outer);
}
foreach ([$data, [], $cursor, $inner, $outer] as $rows) {
    echo readRows($rows, true), '|', readRows($rows), "\n";
}
$inner->fail = true;
try {
    readRows($outer);
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
}
$inner->fail = false;
foreach ($outer as &$value) $value *= 2;
unset($value);
echo readRows($outer), readRows($data), "\n";
$custom = new CustomCursor($data);
$inner->source = $custom;
echo readRows($outer), "\n";
try {
    foreach ($outer as &$value) echo "unexpected\n";
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
echo $outer->calls, '/', $inner->calls, '/', $custom->rewinds, "\n";

$inner->source = new class implements Iterator {
    private int $pos = 0;
    public function rewind(): void { $this->pos = 0; }
    public function valid(): bool { return $this->pos < 2; }
    public function current(): mixed { return $this->pos * 10; }
    public function key(): mixed { return $this->pos; }
    public function next(): void { ++$this->pos; }
};
echo readRows($outer, true), '|', readRows($outer), "\n";
