<?php
declare(strict_types=1);

function selectWords(string $text, string $prefix): string {
    $words = array_map(static fn($s) => strtolower(trim($s)), explode(',', $text));
    $kept = array_filter($words, static fn($s) =>
        strpos($s, $prefix) === 0 && !in_array($s, ['skip'], true)
    );
    return implode('|', array_map(static fn($s) => substr($s, 1), $kept));
}

foreach ([' Sun,skip,sea,,Moon', 'snow, Sky,Stone'] as $text) {
    $selected = selectWords($text, 's');
    $result = preg_replace_callback('/[a-z]+/', static fn($m) => strtoupper($m[0]),
        $selected, -1, $count);
    var_dump($result, $count, str_replace('|', '/', $result, $count), $count);
}

$items = ['a' => 0, 'b' => '0', 'c' => 'yes'];
var_dump(array_map(null, $items), array_filter($items), array_filter($items, null, ARRAY_FILTER_USE_KEY));
var_dump(array_filter($items, static fn($v, $k) => $k === 'a' || $v, ARRAY_FILTER_USE_BOTH));

// Discarding a return value must still run callbacks and update output references.
$seen = [];
array_map(static function ($n) use (&$seen) { $seen[] = $n; }, [2, 1]);
preg_replace_callback('/./', static function ($m) use (&$seen) {
    $seen[] = $m[0];
    return $m[0];
}, 'xy', -1, $count);
var_dump($seen, $count);

try {
    array_filter([1, 2, 3], static function ($n) {
        echo debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS)[1]['function'], " $n\n";
        if ($n === 2) throw new RuntimeException('stop');
        return true;
    });
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
}

foreach ([
    static fn() => array_map(null),
    static fn() => array_filter([], null, 0, 1),
    static fn() => strpos('one'),
    static fn() => explode('', 'two'),
    static fn() => substr([], 0),
] as $call) {
    try {
        $call();
    } catch (Throwable $e) {
        echo $e::class, ' ', $e->getMessage(), "\n";
    }
}
