<?php
declare(strict_types=1);

// A pending variadic call owns its fixed parameters and its tail across
// recursion, suspension inside a builtin, and reentry from an error handler.
function descend(int $depth, string $tag, int &...$tail): array {
    if ($depth > 0) {
        return descend($depth - 1, $tag, ...$tail);
    }
    $tail[0] += 2;
    $tail['named'] += 3;
    return array_map(static function (int $value) use (&$tail) {
        Fiber::suspend($value);
        trigger_error('inspect', E_USER_NOTICE);
        return [$tail, $value];
    }, [$tail[1]]);
}

set_error_handler(static function (int $level, string $message): bool {
    echo $message, "\n";
    foreach (debug_backtrace() as $frame) {
        if ($frame['function'] === 'array_map') {
            var_dump(count($frame['args']), $frame['args'][1]);
        }
        if ($frame['function'] === 'descend') {
            var_dump($frame['args']);
            break;
        }
    }
    return true;
});
$x = 5;
$y = 10;
$fiber = new Fiber(static function () use (&$x, &$y) {
    return descend(12, 'nested', $x, $x, named: $y);
});
var_dump($fiber->start(), $x, $y);
$x = 21;
var_dump(array_filter([0, 2, 3], static fn($n) => $n > 1));
$fiber->resume();
var_dump($fiber->getReturn(), $x, $y);
restore_error_handler();

function collect(string $tag, int ...$values): array {
    return [$tag, $values, func_get_args()];
}
try {
    collect('bad', 1, '2', last: 3);
} catch (TypeError $e) {
    echo $e->getTrace()[0]['function'], " rejected the tail\n";
}
var_dump(collect('again', 4, 5, last: 6));

// A non-variadic frame can also receive extra owners in the SEND buffer.
function inspectExtra($first) {
    return [func_get_args(), debug_backtrace(0, 1)[0]['args']];
}
var_dump(inspectExtra('first', ['second'], 'third'));

// Named unpacking must apply the variadic parameter's passing mode.
function changeNamed($delta, &...$values): void {
    $values['amount'] += $delta;
}
$amount = 1;
changeNamed(3, ...['amount' => &$amount]);
call_user_func_array('changeNamed', [4, 'amount' => &$amount]);
(new ReflectionFunction('changeNamed'))->invokeArgs([5, 'amount' => &$amount]);
var_dump($amount);
$values = ['amount' => 5];
$copy = $values;
changeNamed(6, ...$values);
var_dump($values, $copy);
set_error_handler(static function ($level, $message) {
    echo $message, "\n";
    return true;
});
changeNamed(7, ...(static function () { yield 'amount' => 8; })());
call_user_func_array('changeNamed', [9, 'amount' => 10]);
restore_error_handler();
