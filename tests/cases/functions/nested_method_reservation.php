<?php
declare(strict_types=1);

class ReadSource implements IteratorAggregate, ArrayAccess {
    public bool $observe = false;
    private array $data = [5, 8];

    public function getIterator(): Traversable {
        if ($this->observe) {
            $frame = debug_backtrace()[0];
            echo $frame['class'], ' ', $frame['function'], ' ', count($frame['args']), "\n";
        }
        return new ArrayIterator($this->data);
    }

    public function offsetGet(mixed $index): mixed {
        if ($index === -1) {
            $frame = debug_backtrace()[0];
            var_dump(static::class, $frame['function'], $frame['args'], $frame['object'] === $this);
            throw new OutOfBoundsException('missing');
        }
        return $this->data[$index];
    }
    public function offsetExists(mixed $index): bool { return isset($this->data[$index]); }
    public function offsetSet(mixed $index, mixed $value): void { $this->data[$index] = $value; }
    public function offsetUnset(mixed $index): void { unset($this->data[$index]); }
}
class DerivedSource extends ReadSource {}

$source = new DerivedSource;
$weak = WeakReference::create($source);
$sum = 0;
for ($i = 0; $i < 128; ++$i) {
    $source->observe = $i === 100;
    foreach ($source as $key => $value) {
        $source[$key] = $value + 1;
        $sum += $source[$key];
    }
    if ($source->observe) {
        try {
            $unused = $source[-1];
        } catch (OutOfBoundsException $e) {
            echo $e->getMessage(), "\n";
        }
    }
}
var_dump($sum, $source[0], isset($source[2]));
unset($source, $e);
var_dump($weak->get());

class RefSource {
    private int $number = 9;
    public function &__get(string $name): int { return $this->number; }
}
$r = new RefSource;
for ($i = 0; $i < 96; ++$i) {
    $slot =& $r->n;
    ++$slot;
}
var_dump($r->n);
