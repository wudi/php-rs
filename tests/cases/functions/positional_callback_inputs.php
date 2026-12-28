<?php
declare(strict_types=1);

function callbackFrames(): void {
    foreach (debug_backtrace() as $frame) {
        if (in_array($frame['function'], ['array_map', 'array_filter', 'preg_replace_callback'], true)) {
            echo $frame['function'], ' ', count($frame['args']), "\n";
        }
    }
}

function collectMatches(string $text, int $limit, int &$count, bool $trace): string {
    $alias =& $count;
    return preg_replace_callback('/(é)|(x)/u', static function ($match) use (&$alias, $trace) {
        if ($trace) {
            callbackFrames();
            var_dump($match, $alias);
        }
        ++$alias;
        return '[' . $match[0][1] . ']';
    }, $text, $limit, $count, PREG_OFFSET_CAPTURE | PREG_UNMATCHED_AS_NULL);
}

$count = 0;
for ($i = 0; $i < 96; ++$i) {
    $text = collectMatches("é\0x", -1, $count, false);
}
var_dump(bin2hex($text), $count);
foreach ([0, 1, -1] as $limit) {
    var_dump(bin2hex(collectMatches("é\0x", $limit, $count, true)), $count);
}

set_error_handler(static function ($level, $message) {
    echo $level, ' ', $message, "\n";
    callbackFrames();
    return true;
});
$last = 'second';
$items = ['first', &$last];
var_dump(array_map(static function ($v) use (&$last) {
    $last = 'changed';
    return array_filter([$v], static function ($s) {
        trigger_error($s);
        return true;
    });
}, $items));
restore_error_handler();

try {
    preg_replace_callback('/./', static function ($m) {
        if ($m[0] === 'b') throw new RuntimeException('stop');
        return strtoupper($m[0]);
    }, 'abc', -1, $count);
} catch (RuntimeException $e) {
    echo $e->getMessage(), ' ', $e->getTrace()[1]['function'], "\n";
}
var_dump($count);
try {
    preg_replace_callback('/./', 'strval', 'x', '1', $count);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump(preg_replace_callback('/./u', static fn($m) => '!', "\xff", 1, $count), $count, preg_last_error());
var_dump(preg_replace_callback('/./', static fn($m) => $m[0], ['ab', 'c'], count: $count), $count);
