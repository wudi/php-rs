<?php
declare(strict_types=1);

function gather(int $depth, string $prefix = 'base', int ...$values): array {
    if ($depth) {
        return call_user_func_array(__FUNCTION__, [$depth - 1, $prefix, ...$values]);
    }
    return [$prefix, $values, func_get_args()];
}

$fn = new ReflectionFunction('gather');
$n = 3;
var_dump(call_user_func_array('gather', [3, 'list', 4, 5]));
var_dump($fn->invokeArgs([0, 'snapshot', &$n, 8]));
var_dump($fn->invokeArgs(['depth' => 0, 'last' => 9]));
try {
    call_user_func_array('gather', [0, 'strict', '7']);
} catch (TypeError $e) {
    echo $e->getTrace()[0]['function'], " strict\n";
}

function update(int &$x, int &...$tail): void {
    $x++;
    $tail[0] += 2;
}
call_user_func_array('update', [&$n, &$n]);
var_dump($n);
set_error_handler(static function ($level, $message) {
    echo $message, "\n";
    foreach (debug_backtrace() as $frame) {
        if (in_array($frame['function'], ['array_map', 'array_filter'], true)) {
            echo $frame['function'], ' ', count($frame['args']), "\n";
        }
    }
    return true;
});
call_user_func_array('update', [1, 2]);

$fiber = new Fiber(static function () use (&$n) {
    return array_filter([1, 2], static function ($v) use (&$n) {
        $mapped = array_map(static function ($x) use (&$n) {
            if ($x === 1) {
                Fiber::suspend($n);
                trigger_error('resumed', E_USER_NOTICE);
            }
            return $x + $n;
        }, [$v]);
        return $mapped[0] % 2;
    });
});
var_dump($fiber->start());
$n = 10;
var_dump(array_map(static fn(string $s): string => strtoupper($s), ['aa', 'bb']));
$fiber->resume();
var_dump($fiber->getReturn());
restore_error_handler();

try {
    array_map(static function ($v) {
        throw new RuntimeException($v);
    }, ['caught']);
} catch (RuntimeException $e) {
    echo $e->getMessage(), ' ', $e->getTrace()[1]['function'], "\n";
}

$iterator = new ArrayIterator(['a' => 1]);
var_dump($iterator->getArrayCopy(), basename('/a/b.txt', '.txt'));
try {
    new ArrayIterator([], 'bad flags');
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}

final class Rewriter {
    private function convertMatch(array $match): string {
        return strtoupper($match[0]);
    }

    public function run(string $text, int &$count): string {
        return preg_replace_callback('/[a-z]+/', [$this, 'CONVERTmatch'], $text, -1, $count);
    }
}
$rewriter = new Rewriter();
$count = -1;
foreach (['ab12cd', '123', 'ef'] as $text) {
    var_dump($rewriter->run($text, $count), $count);
}
var_dump(array_map(static function (string $s) {
    static $calls = 0;
    return ++$calls . strtoupper($s);
}, ['x', 'y']));
var_dump(array_map(strtoupper(...), ['a', 'b']));
var_dump(array_slice(array: ['a' => 1, 2], offset: 0, preserve_keys: true));
