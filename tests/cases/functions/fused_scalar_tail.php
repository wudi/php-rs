<?php
// A single extra positional scalar lives after all of the callee's slots.
// A local and a temporary must not overwrite it. Check both call paths.
function inspectTail($item) {
    $local = $item + 1;
    return [$local, func_num_args(), func_get_arg(1), func_get_args(), debug_backtrace()[0]['args']];
}

$callback = static function ($item) {
    $local = $item + 1;
    return [$local, func_num_args(), func_get_arg(1), func_get_args(), debug_backtrace()[0]['args']];
};
foreach ([null, false, true, 0, 27, 3.5, 'key', ['key']] as $key) {
    echo json_encode([inspectTail(9, $key), $callback(9, $key)]), "\n";
}

// Force the ordinary path at the same site after a successful direct call.
function callTail($callback, $value, $key) {
    return $callback($value, $key);
}
foreach ([$callback, 'inspectTail', $callback] as $target) {
    foreach ([15, 'fallback', 16] as $key) {
        echo json_encode(callTail($target, 4, $key)), "\n";
    }
}

function changeTail(&$value) {
    ++$value;
    return func_get_args();
}
$value = 3;
echo json_encode([changeTail($value, 9), $value]), "\n";
try {
    $callback(item: 2, unknown: 4);
} catch (Error $e) {
    echo $e::class, ' ', $e->getMessage(), "\n";
}
echo json_encode($callback(...[6, 42])), "\n";

$events = [];
set_error_handler(function ($level, $message) use (&$events, $callback) {
    $events[] = [$message, $callback(7, 10)];
    throw new RuntimeException('stop');
});
try {
    $callback(8, $missing);
} catch (RuntimeException $e) {
    $events[] = $e->getMessage();
} finally {
    restore_error_handler();
    $events[] = $callback(8, 11);
}
echo json_encode($events), "\n";
