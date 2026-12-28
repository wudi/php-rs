<?php
declare(strict_types=1);

class Items implements IteratorAggregate {
    public int $calls = 0;
    public function __construct(public mixed $data) {}
    public function getIterator(): Traversable {
        ++$this->calls;
        return new ArrayIterator($this->data);
    }
}
class ChildItems extends Items {}

function collectItems(Items $items): array {
    $out = [];
    foreach ($items as $key => $value) {
        $out[$key] = $value;
    }
    return $out;
}

$items = new ChildItems(['a' => 1]);
for ($i = 0; $i < 96; ++$i) {
    $items->data['a'] = $i;
    $last = collectItems($items);
}
var_dump($last, $items->calls);
// Change a hot property read to a reference, then fail inside the internal
// constructor. The increment preceding the read must never be replayed.
$data =& $items->data;
$data = ['b' => 2];
var_dump(collectItems($items));
$data = false;
try {
    collectItems($items);
} catch (TypeError $e) {
    echo $e->getTrace()[0]['function'], ' ', $items->calls, "\n";
}
$data = ['c' => 3];
var_dump(collectItems($items), $items->calls);

class LocalGuard {
    public function __construct(private int $mode) {}
    public function __destruct() {
        if ($this->mode) {
            echo 'drop ', (string) new Label(0), "\n";
        }
        if ($this->mode === 2) {
            throw new Exception('cleanup');
        }
    }
}
class Label {
    public int $mode = 0;
    public function __construct(private int $depth) {}
    public function __toString(): string {
        // A method static requires a frame even after warmup.
        static $visits = 0;
        ++$visits;
        if ($this->mode) {
            echo 'visit ', $visits, "\n";
        }
        $guard = new LocalGuard($this->mode);
        return $this->depth ? '+' . new self($this->depth - 1) : 'end';
    }
    public function __get(string $key): mixed {
        $label = new self($this->depth);
        if ($key === 'fail') {
            throw new Exception((string) $label);
        }
        return func_get_args()[0] . '/' . $label;
    }
}
$label = new Label(2);
for ($i = 0; $i < 96; ++$i) {
    $last = [$label->text, (string) $label];
}
var_dump($last, (string) new Label(28));
$label->mode = 1;
var_dump((string) $label);
$label->mode = 2;
try {
    echo (string) $label;
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}
try {
    echo $label->fail;
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}
$label->mode = 0;
var_dump((string) $label);

class DelayedItems implements IteratorAggregate {
    public function __construct(private Label $label) {}
    public function getIterator(): Traversable {
        yield 'before' => (string) $this->label;
        yield 'after' => $this->label->text;
    }
}
foreach (new DelayedItems($label) as $key => $text) {
    echo "$key=$text\n";
}
