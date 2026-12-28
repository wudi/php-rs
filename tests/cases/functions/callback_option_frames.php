<?php
declare(strict_types=1);

function showOptions(): void {
    foreach (debug_backtrace() as $frame) {
        $name = $frame['function'];
        if ($name === 'array_filter' || $name === 'preg_replace_callback' || $name === 'array_map') {
            echo $name, ' ', count($frame['args']), "\n";
        }
    }
}

set_error_handler(static function (int $level, string $message): bool {
    echo $message, "\n";
    showOptions();
    return true;
});
$keep = static function ($value): bool {
    trigger_error('predicate');
    return $value !== 0;
};
var_dump(array_filter([0, 2], $keep), array_filter([0, 2], $keep, 0));
var_dump(array_filter(['k' => 0], $keep, ARRAY_FILTER_USE_KEY));
var_dump(array_filter([0, 2], null));
$last = 4;
$items = [0, &$last];
var_dump(array_map(static function (int $n) {
    return array_filter([$n], static function (int $v) {
        showOptions();
        return $v > 0;
    });
}, $items));
restore_error_handler();

$cb = static function (array $match): string {
    showOptions();
    return '[' . $match[0] . ']';
};
$alias =& $count;
foreach ([0, 1, -1] as $limit) {
    $count = 99;
    var_dump(preg_replace_callback('~.~u', $cb, "é\0", $limit, $count), $alias);
}
var_dump(preg_replace_callback('~.~', $cb, 'a'));
var_dump(preg_replace_callback('~.~', $cb, 'ab', 1));
var_dump(preg_replace_callback('~.~', $cb, 'ab', count: $count), $alias);
var_dump(preg_replace_callback('~.~u', $cb, "\xff", -1, $count), $alias, preg_last_error());
try {
    array_filter([1], $keep, '1');
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
try {
    preg_replace_callback('~.~', static function ($m) {
        if ($m[0] === 'b') {
            showOptions();
            throw new RuntimeException('stop');
        }
        return strtoupper($m[0]);
    }, 'abc', -1, $count);
} catch (RuntimeException $e) {
    echo $e->getMessage(), ' ', $e->getTrace()[1]['function'], "\n";
}
var_dump($alias);

// A first unmatched pair created during shutdown has no cache owner.
register_shutdown_function(static function () {
    preg_match('~(a)?(b)~', 'b', $row, PREG_OFFSET_CAPTURE | PREG_UNMATCHED_AS_NULL);
    debug_zval_dump($row[1]);
});
