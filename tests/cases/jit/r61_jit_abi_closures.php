<?php
declare(strict_types=1);

class CallbackResult {
    public static array $log = [];
    public function __construct(private int $id) {}
    public function __destruct() { self::$log[] = $this->id; }
}

function mappedRows($rows, $offset, $trace = false) {
    return array_map(static function ($n) use ($offset, $trace) {
        if ($trace) {
            $frames = debug_backtrace();
            echo $frames[1]['function'], ' ', count($frames[1]['args']), ' ',
                 $frames[2]['function'], ' ', $frames[1]['line'], "\n";
        }
        if ($n < 0) throw new DomainException('map');
        return $n + $offset;
    }, $rows);
}

function useCallbacks($rows, $offset, $subject) {
    $mapped = array_map(static fn($n) => $n + $offset, array_values($rows));
    $filtered = array_filter($mapped, static function ($n) use ($offset) {
        if ($n < 0) throw new DomainException('filter');
        return $n > $offset;
    });
    $count = 0;
    $text = preg_replace_callback('/[0-9]/', static function ($match) use (&$count, $offset) {
        ++$count;
        if ($match[0] === '0') throw new DomainException('replace');
        return (string) ($offset + (int) $match[0]);
    }, $subject);
    return [$filtered, $text, $count];
}

function discardRows($rows) {
    array_map(static fn($n) => new CallbackResult($n), $rows);
    CallbackResult::$log[] = 'after';
}

function nestedRows($rows, $k) {
    $nested = array_map(static fn($row) => mappedRows($row, $k), $rows);
    $callable = is_callable(static fn() => $k);
    return [$nested, $callable];
}

function missingTail($rows, $missing) {
    if ($missing) unset($rows);
    return array_map(static fn($n) => $n, $rows);
}

function callbackFrames($rows, $subject, $trace) {
    $kept = array_filter($rows, static function ($n) use ($trace) {
        if ($trace) echo debug_backtrace()[1]['function'], "\n";
        return $n > 0;
    });
    return preg_replace_callback('/./', static function ($m) use ($trace, $kept) {
        if ($trace) echo debug_backtrace()[1]['function'], "\n";
        return $m[0] . count($kept);
    }, $subject);
}

for ($i = 0; $i < 120; ++$i) {
    $a = mappedRows([1, 2], $i);
    $b = useCallbacks(['x' => 0, 'y' => 2], $i, 'a2b3');
    $c = nestedRows([[1], [2, 3]], $i);
    discardRows([$i, $i + 1]);
    missingTail($a, false);
    callbackFrames($a, 'x', false);
}
var_dump($a, $b, $c, array_slice(CallbackResult::$log, -3));
var_dump(mappedRows([3], 7, true));
var_dump(callbackFrames([3], 'x', true));
foreach ([
    static fn() => mappedRows([1, -1], 1),
    static fn() => useCallbacks([-2], 1, '1'),
    static fn() => useCallbacks([1], 1, '10'),
] as $invoke) {
    try {
        $invoke();
    } catch (DomainException $e) {
        $frames = $e->getTrace();
        echo $e->getMessage(), ' ', $frames[1]['function'], ' ', $frames[2]['function'], "\n";
    }
}
set_error_handler(static function ($level, $message) {
    echo $message, "\n";
    var_dump(mappedRows([4], 5));
    return true;
});
try {
    missingTail([1], true);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
restore_error_handler();
var_dump(mappedRows([7], 9));
