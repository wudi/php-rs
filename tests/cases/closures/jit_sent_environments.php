<?php
function retainCallback(Closure $callback) {
    return $callback;
}

class CallbackFactory {
    public function __construct(private string $name) {}

    public function unbound() {
        return retainCallback(static fn() => [static::class, isset($this)]);
    }

    public function bound() {
        return retainCallback(fn() => [$this->name, static::class]);
    }

    public function snapshot($prefix, $row) {
        return retainCallback(static fn() => [$prefix, $row['id']]);
    }

    public function transform($items, $offset) {
        return array_map(fn($n) => $this->name . ($n + $offset), array_values($items));
    }

    public function counter() {
        return retainCallback(static function () {
            static $count = 10;
            return ++$count;
        });
    }
}

class ChildFactory extends CallbackFactory {}

$factory = new ChildFactory('child');
$other = new CallbackFactory('base');
for ($i = 0; $i < 200; ++$i) {
    $a = $factory->unbound();
    $b = $other->unbound();
    $c = $factory->bound();
    $d = $factory->snapshot("n$i", ['id' => $i]);
    $mapped = $factory->transform(['a' => 1, 'b' => 2], $i);
    $first = $factory->counter();
}
$second = $factory->counter();
var_dump($first(), $first(), $second(), $mapped);
var_dump($a !== $factory->unbound(), $a(), $b(), $c(), $d());
var_dump((new ReflectionFunction($a))->getStaticVariables());
$row = ['id' => 42];
$next = $factory->snapshot('next', $row);
$row['id'] = 99;
var_dump($d(), $next(), (new ReflectionFunction($next))->getClosureUsedVariables());

$weak = WeakReference::create($factory);
unset($factory);
var_dump($weak->get() !== null, $c());
unset($c);
var_dump($weak->get() === null, $a());
