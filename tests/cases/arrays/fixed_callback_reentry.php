<?php
declare(strict_types=1);

class CallbackBase {
    private int $calls = 0;

    public function label(int $n, string $suffix = '!'): string {
        return static::class . ++$this->calls . ':' . $n . $suffix;
    }

    public static function odd(int $n): bool {
        return $n % 2 !== 0;
    }
}
class CallbackChild extends CallbackBase {}

$target = new CallbackChild();
foreach ([[], ['3'], ['1', '2', '3'], [2 => '5', 'x' => '4', 8 => '7']] as $input) {
    // Internal callbacks accept numeric strings even from a strict caller.
    var_dump(array_map([$target, 'label'], $input));
    var_dump(array_filter($input, [CallbackChild::class, 'odd']));
}

$items = [1, 2, 3, 4, 5];
unset($items[1]);
var_dump(array_filter($items, function ($n) use (&$items) {
    if ($n === 1) {
        unset($items[2]);
        $items['later'] = 9;
    }
    return $n !== 4;
}), $items);
var_dump(array_filter($items, 'is_string', ARRAY_FILTER_USE_KEY));
var_dump(array_filter($items, fn($v, $k) => is_int($k) && $v > 1, ARRAY_FILTER_USE_BOTH));

$shared = 7;
$refs = [&$shared, 2, &$shared];
var_dump(array_map(function ($n) use (&$shared) {
    $shared += 3;
    return $n;
}, $refs));
$kept = array_filter($refs, function ($n) use (&$shared) {
    ++$shared;
    return $n > 2;
});
$shared = 99;
var_dump($kept);
set_error_handler(static function ($level, $text) { echo $level, ' ', $text, "\n"; });
function needsReference(&$n) { return ++$n; }
var_dump(array_map('needsReference', [1, 2]));
restore_error_handler();

$events = [];
try {
    array_reduce([1, 2, 3, 4], function ($sum, $n) use (&$events) {
        $events[] = $n;
        if ($n === 3) throw new RuntimeException((string)$sum);
        return $sum + $n;
    }, 0);
} catch (RuntimeException $e) {
    var_dump($events, $e->getMessage());
}
try {
    array_map([$target, 'label'], ['8', 'bad', '10']);
} catch (TypeError $e) {
    echo $e::class, "\n";
}
var_dump(array_map([$target, 'label'], [11, 12]));
$generators = array_map(static function ($v) { yield $v * 2; }, [2, 5, 8]);
foreach ($generators as $g) var_dump($g->current());

$fiber = new Fiber(static function () use ($target) {
    return array_map(function ($v) use ($target) {
        Fiber::suspend($v);
        return $target->label($v);
    }, [2, 4]);
});
var_dump($fiber->start(), $fiber->resume(), $fiber->resume(), $fiber->getReturn());

// A late exception must leave the same closure usable on the next call.
$stop = 0;
$step = static function (int $v) use (&$stop): int {
    if ($v === $stop) throw new LogicException("stop at $v");
    return $v + 1;
};
$sequence = range(1, 150);
for ($i = 0; $i < 4; ++$i) {
    $stop = $i === 2 ? 147 : 0;
    try {
        var_dump(array_sum(array_filter(array_map($step, $sequence), [CallbackChild::class, 'odd'])));
    } catch (LogicException $e) {
        echo $e->getMessage(), "\n";
    }
}
