<?php
function invokeMany(Closure $callback, ...$args) {
    return $callback(...$args);
}

class CallbackOwner {
    public int $calls = 0;

    function __construct(private int $bias) {}

    function map(array $items, int $offset) {
        return array_map(function ($item) use ($offset) {
            ++$this->calls;
            if ($item < 0) throw new DomainException("bad $item");
            return $this->bias + $offset + $item;
        }, array_values($items));
    }

    function select(array $items, int $min) {
        return array_filter($items, static fn($item) => $item >= $min);
    }

    function collect(int $n) {
        return invokeMany(static fn(...$args) => [$n, $args], ++$n, $n + 1);
    }

    function update(&$total, $n) {
        return invokeMany(function ($delta) use (&$total) {
            return $total += $delta;
        }, $n);
    }
}

$owner = new CallbackOwner(10);
$total = 0;
for ($i = 0; $i < 200; ++$i) {
    $mapped = $owner->map(['x' => $i, 'y' => $i + 2], 3);
    $selected = $owner->select($mapped, $i + 14);
    $args = $owner->collect($i);
    $owner->update($total, $i);
}
var_dump($mapped, $selected, $args, $total);
try {
    $owner->map([1, -2, 3], 4);
} catch (DomainException $e) {
    echo $e->getMessage(), "\n";
}
var_dump($owner->calls, $owner->map([4], 5), $owner->calls);

// A reference in the final argument must resume after the closure send.
function change(Closure $f, &$n) {
    return $f(++$n);
}
function snapshot($n) {
    return change(static fn($next) => [$n, $next], $n);
}
for ($i = 0; $i < 200; ++$i) $result = snapshot($i);
var_dump($result);

// A builtin requiring a writable first argument rejects the temporary.
function rejectTemporary() {
    try {
        sort(static fn() => 1);
    } catch (Error $e) {
        return $e::class;
    }
}
for ($i = 0; $i < 160; ++$i) $error = rejectTemporary();
var_dump($error, $owner->map([2], 1));
