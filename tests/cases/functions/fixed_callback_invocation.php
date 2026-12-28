<?php
declare(strict_types=1);

class JoinRows {
    public function __construct(private string $prefix) {}
    public function pair(int $n, ?string $text): string {
        return $this->prefix . $n . ($text ?? '-');
    }
    public static function keep(int $value, string $key): bool {
        return static::class === ChildRows::class && $value > strlen($key);
    }
}
class ChildRows extends JoinRows {}

$rows = ['a' => '3', 'bc' => '2', 'd' => '9'];
$join = [new ChildRows('#'), 'pair'];
for ($i = 0; $i < 120; ++$i) {
    $pairs = array_map($join, $rows, ["\0", 'é']);
    $kept = array_filter($rows, [ChildRows::class, 'keep'], ARRAY_FILTER_USE_BOTH);
}
var_dump(array_map('bin2hex', $pairs), $kept);
var_dump(array_filter($rows, static fn($k) => $k !== 'bc', ARRAY_FILTER_USE_KEY));
var_dump(array_map(static fn($a, $b, $c) => [$a, $b, $c], [1], [2, 3], []));
var_dump(array_find_key($rows, static fn(int $n, $k) => $n === 2 && $k === 'bc'));

$last = 7;
$data = [1, &$last];
set_error_handler(static function ($level, $msg) {
    echo str_contains($msg, 'by reference') ? "ref warning\n" : "$msg\n";
    return true;
});
var_dump(array_map(static function (&$n, $inc) {
    $n += $inc;
    return $n;
}, $data, [10, 20]), $last);
restore_error_handler();

$seen = [];
try {
    array_reduce($data, static function ($sum, $n) use (&$seen, &$last) {
        $seen[] = $n;
        if ($sum) {
            throw new RuntimeException('stop');
        }
        $last = 42;
        return $n;
    }, 0);
} catch (RuntimeException $e) {
    echo $e->getTrace()[1]['function'], ' ', $e->getMessage(), "\n";
}
var_dump($seen);

$visit = static function (array $m): string {
    $trace = debug_backtrace();
    echo $trace[1]['function'], '/', count($trace[1]['args']), "\n";
    return '[' . preg_replace_callback('/a/', static fn($m) => 'A', $m[0]) . ']';
};
var_dump(preg_replace_callback('/./us', $visit, "a\0é"));
var_dump(preg_replace_callback('/./u', $visit, "\xff"), preg_last_error());
$count = -1;
var_dump(preg_replace_callback('/(?<v>é)|a/u', static function ($m) {
    return json_encode([$m['v'], $m[0]], JSON_UNESCAPED_UNICODE);
}, ['éaa', 'aé'], 2, $count, PREG_OFFSET_CAPTURE | PREG_UNMATCHED_AS_NULL), $count);
var_dump(preg_replace_callback_array(['/a/' => $visit, '/A/' => $visit], 'aa', 1, $count), $count);
try {
    preg_replace_callback('/./', static function ($m) {
        if ($m[0] === 'b') {
            throw new LogicException('interrupted');
        }
        return $m[0];
    }, 'abc');
} catch (LogicException $e) {
    echo $e->getTrace()[1]['function'], ' ', $e->getMessage(), "\n";
}
var_dump(preg_replace_callback('/./', $visit, 'a', 0, $count), $count);

// A suspended callback must resume with its original binding and frame.
$fiber = new Fiber(static function () {
    $offset = 1;
    return array_filter(['2', '3', '4'], static function (int $v) use (&$offset) {
        if ($v === 3) {
            $offset = Fiber::suspend(debug_backtrace()[1]['function']);
        }
        return $v > $offset;
    });
});
var_dump($fiber->start());
var_dump(array_map([$join[0], 'pair'], ['8'], ['!']));
$fiber->resume(3);
var_dump($fiber->getReturn());
