<?php
class WrappedSequence implements IteratorAggregate {
    public function __construct(private Traversable $source) {}
    public function getIterator(): Traversable { return $this->source; }
}

class ObservedSequence extends ArrayIterator {
    public function rewind(): void {
        echo "rewind\n";
        parent::rewind();
    }
    public function current(): mixed {
        if ($this->key() === 2) {
            throw new RuntimeException("stop");
        }
        return parent::current();
    }
}

function entries() {
    try {
        yield 'k' => 5;
        yield 6;
    } finally {
        echo "finished\n";
    }
}

function visit(Traversable $source) {
    try {
        foreach ($source as $k => $v) {
            echo "$k=$v\n";
        }
    } catch (Throwable $e) {
        echo $e->getMessage(), "\n";
    }
}

$it = new ArrayIterator(['first' => 1, 'second' => 2]);
$outer = new WrappedSequence(new WrappedSequence($it));
foreach ($outer as &$item) {
    $item *= 3;
}
unset($item);
visit($outer);
visit(new WrappedSequence(new ObservedSequence([7, 8, 9])));
$g = entries();
$wrapped = new WrappedSequence($g);
foreach ($wrapped as $v) {
    echo "break $v\n";
    break;
}
$g->next();
visit($wrapped);
$g->next();
visit($g);
visit(new WrappedSequence(entries()));
