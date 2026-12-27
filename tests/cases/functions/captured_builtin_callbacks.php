<?php
declare(strict_types=1);

class CallbackOwner {
    private string $prefix = "s\0";
    public function mapper(int &$calls): Closure {
        return function (int $n) use (&$calls): string {
            static $serial = 0;
            ++$calls;
            return static::class . ':' . $this->prefix . (++$serial) . ':' . $n;
        };
    }
}
class DerivedOwner extends CallbackOwner {}

$owner = new DerivedOwner();
$calls = 0;
$map = $owner->mapper($calls);
unset($owner);
for ($i = 0; $i < 100; ++$i) {
    $last = array_map($map, ['2']);
}
var_dump($last, array_map($map, ['a' => 3, 7 => 4]), $calls);
try {
    array_map($map, [5, [], 6]);
} catch (TypeError $e) {
    echo get_class($e), " ", $calls, "\n";
}

$tail = 8;
$source = [1, 3 => &$tail, 'z' => 7];
$test = static function ($v, $key) use (&$tail) {
    if ($key === 0) $tail = 10;
    if ($v === 10) $tail = 12;
    return $v % 2 === 0;
};
$kept = array_filter($source, $test, ARRAY_FILTER_USE_BOTH);
var_dump($kept);
$tail = 14;
var_dump($kept, array_filter($source, static fn($key) => $key !== $tail, ARRAY_FILTER_USE_KEY));
$threshold = 1;
var_dump(array_filter([0, 2, 3], static fn(int $v) => $v > $threshold));
set_error_handler(static function ($severity, $message) {
    echo $severity, ' ', str_contains($message, 'reference') ? 'reference' : $message, "\n";
});
var_dump(array_map(static function (&$n) use ($threshold) {
    return $n += $threshold;
}, [3]));
restore_error_handler();

try {
    array_filter([1, 2, 3], static function ($n) use (&$calls) {
        ++$calls;
        if ($n === 2) throw new RuntimeException('stop');
        return true;
    });
} catch (RuntimeException $e) {
    echo $e->getMessage(), " ", $calls, "\n";
}
$task = new Fiber(static function () use ($map) {
    return array_map(static function ($n) use ($map) {
        Fiber::suspend($map($n));
        return $map($n + 1);
    }, [4]);
});
var_dump($task->start());
$task->resume();
var_dump($task->getReturn(), $calls);
