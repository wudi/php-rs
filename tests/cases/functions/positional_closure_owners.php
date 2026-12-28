<?php
declare(strict_types=1);

// Keep both builtin frames live while the caller replaces its input.
$input = ['first', 'second'];
$trace = [];
$fiber = new Fiber(static function () use (&$input, &$trace) {
    return array_map(static function ($word) use (&$trace) {
        return array_filter([$word, ''], static function ($part) use (&$trace) {
            if ($part === 'first') {
                $trace = debug_backtrace(0, 4);
                Fiber::suspend($part);
            }
            return $part !== '';
        });
    }, $input);
});
var_dump($fiber->start());
$input = ['replacement'];
$fiber->resume();
var_dump($fiber->getReturn(), $input);
foreach ($trace as $frame) {
    if ($frame['function'] === 'array_map' || $frame['function'] === 'array_filter') {
        $args = $frame['args'];
        echo $frame['function'], ' ', count($args), "\n";
        var_dump($args[$frame['function'] === 'array_map' ? 1 : 0]);
    }
}

// Both the temporary closure and its input carry a final owner.
final class Marker {
    public function __construct(public string $name) {}
    public function __destruct() {
        echo 'drop ', $this->name, ' ', implode('', array_filter(['', 'ok'])), "\n";
    }
}
function mapper(Marker $held, bool $throw): Closure {
    return static function (Marker $row) use ($held, $throw) {
        if ($throw) throw new RuntimeException($held->name);
        return $row->name;
    };
}
foreach ([false, true] as $throw) {
    try {
        var_dump(array_map(mapper(new Marker('capture'), $throw), [new Marker('row')]));
    } catch (RuntimeException $error) {
        echo 'caught ', $error->getMessage(), "\n";
        unset($error);
    }
}

// Reuse the frame pool for dynamic, named, and non-closure callbacks.
$map = 'array_map';
$callable = new class {
    public function __invoke(string $s): int { return strlen($s); }
};
var_dump($map($callable, ['a', 'bc']), $map(array: ['abc'], callback: $callable));
var_dump(array_filter(['a' => 1, 'b' => 2], static fn($key) => $key === 'b', ARRAY_FILTER_USE_KEY));
