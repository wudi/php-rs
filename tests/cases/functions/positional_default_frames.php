<?php
declare(strict_types=1);

// Literal defaults are visible to the handler, but only supplied arguments
// appear in the trace. A nested handler can recycle its own argument store.
function keepValue($value): bool {
    $frame = debug_backtrace(0, 2)[1];
    echo $frame['function'], ' ', count($frame['args']), "\n";
    if ($value === 'stop') {
        throw new RuntimeException('stopped');
    }
    return (bool) preg_replace_callback('~x~', static function ($m) {
        $frame = debug_backtrace(0, 2)[1];
        echo $frame['function'], ' ', count($frame['args']), "\n";
        return strtoupper($m[0]);
    }, $value);
}
$keep = keepValue(...);
$x = 'x';
$row = [&$x, '0'];
for ($i = 0; $i < 80; ++$i) {
    array_filter($row, static fn($v) => $v !== '0');
}
$result = array_filter($row, $keep);
$x = 'changed';
var_dump($result);
try {
    array_filter(['stop'], $keep);
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
}
foreach ([0, '0', null, 2] as $mode) {
    try {
        var_dump(array_filter(['x' => 'x'], $keep, $mode));
    } catch (TypeError $e) {
        echo $e->getMessage(), "\n";
    }
}
var_dump(array_filter($row), array_filter(array: $row, mode: ARRAY_FILTER_USE_KEY));
var_dump(array_keys(['a' => null, 'b' => false]), array_keys(['a' => null, 'b' => false], null, true));
