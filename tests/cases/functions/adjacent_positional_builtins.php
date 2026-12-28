<?php
declare(strict_types=1);
namespace PositionalBuiltins;

// Reuse the same sites with both the resolved function and live arguments.
function render($map, $input, $width): string {
    return sprintf('%s/%s', implode(',', array_map($map, $input)), str_repeat('.', $width));
}

function select($items, $predicate): array {
    return array_filter($items, $predicate);
}

function replace($pattern, $callback, $text): string {
    return preg_replace_callback($pattern, $callback, $text);
}

$prefix = 'v';
$map = static fn($v) => $prefix . $v;
$filter = static fn($v) => $v !== 0;
$replace = static fn($m) => $prefix . $m[0];
for ($i = 0; $i < 64; ++$i) {
    $text = render($map, [1, 2], 2);
    $selected = select([0, 1, 2], $filter);
    $replaced = replace('/[12]/', $replace, '123');
}
var_dump($text, $selected, $replaced, select([false, 1, 0, '0'], null));

$inspect = static function ($v) {
    $frame = debug_backtrace()[1];
    echo $frame['function'], ' ', count($frame['args']), "\n";
    if ($v === 2) {
        throw new \RuntimeException('second');
    }
    return (string) $v;
};
foreach ([[$inspect, [1, 2], 3], [$map, [0], '2'], ['missing_callback', [0], 1]] as $args) {
    try {
        render(...$args);
    } catch (\Throwable $e) {
        echo $e::class, ' ', $e->getTrace()[0]['function'], "\n";
    }
}
var_dump(render($map, [3], 1));

$items = [1, 2];
$alias =& $items;
$mutate = static function ($value) use (&$alias) {
    $alias[] = $value + 10;
    return $value * 2;
};
for ($i = 0; $i < 2; ++$i) {
    $items = [1, 2];
    var_dump(array_map($mutate, $items), $items);
    parse_str('x[]=1&x[]=2', $out);
    var_dump($out);
    var_dump(array_replace($items, [1 => 9]), array_map(null, $items));
}

function suspendMap($callback, $input) {
    return array_map($callback, $input);
}
$callback = static fn($n) => \Fiber::suspend($n);
for ($i = 0; $i < 2; ++$i) {
    $fiber = new \Fiber(static fn() => suspendMap($callback, [4, 5]));
    var_dump($fiber->start(), $fiber->resume(40));
    $fiber->resume(50);
    var_dump($fiber->getReturn());
}

// The same send site may stop being a plain local after a successful call.
set_error_handler(static function ($level, $message) {
    echo $message, "\n";
    return true;
});
foreach ([false, true, false] as $missing) {
    $word = 'ab';
    if ($missing) unset($word);
    try {
        var_dump(str_repeat($word, 2));
    } catch (\TypeError $e) {
        echo $e->getTrace()[0]['function'], "\n";
    }
}
restore_error_handler();

$dynamic = 'array_filter';
var_dump($dynamic([0, 1, 2], $filter), array_filter(callback: $filter, array: [1, 0]));
$record = static function ($value) {
    echo "unused $value\n";
};
for ($i = 0; $i < 2; ++$i) {
    array_map($record, [1, 2]);
}
