<?php
declare(strict_types=1);

function overlayPair($base, $changes) {
    return array_replace($base, $changes);
}

function makeBase(&$alias) {
    $a = [4 => 'first', 'shared' => &$alias, 12 => 'gone'];
    unset($a[12]);
    next($a);
    return $a;
}

$alias = 'old';
$base = makeBase($alias);
$patch = [4 => 'new', '04' => 'string', -2 => 'negative'];
for ($i = 0; $i < 100; ++$i) {
    $result = overlayPair($base, $patch);
    $empty = overlayPair($base, []);
    $temporary = array_replace(makeBase($alias), []);
    array_replace($base, $patch);
}
$result['shared'] = 'changed';
$empty[4] = 'private';
foreach ([$base, $result, $empty, $temporary] as $a) {
    $a[] = 'next';
    var_dump(key($a), array_keys($a), array_values($a));
}
var_dump($alias, array_replace(...[$base, $patch]), array_replace($base, [], [4 => 0]));
try {
    overlayPair($base, false);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}

function transformRows($callback, $rows) {
    return array_map($callback, $rows);
}
$upper = static fn(string $s): string => strtoupper($s);
for ($i = 0; $i < 100; ++$i) {
    $mapped = transformRows($upper, ['a', "b\0"]);
    $kept = array_filter($mapped, static fn($v) => $v !== 'A');
    json_last_error();
}
var_dump($mapped, $kept, transformRows($upper, ['key' => 'c']));
$live = 'b';
$rows = ['a', &$live];
$callback = static function ($s) use (&$live) {
    $live = 'later';
    return array_filter([$s], static function ($v) {
        foreach (debug_backtrace() as $frame) {
            if (in_array($frame['function'], ['array_map', 'array_filter'], true)) {
                echo $frame['function'], ' ', count($frame['args']), "\n";
            }
        }
        return $v !== '';
    });
};
var_dump(transformRows($callback, $rows), $rows, array_filter([[], ['x'], null]));
$count = 9;
$replace = static function ($m) use (&$count) {
    echo $count++, ' ', count(debug_backtrace()[1]['args']), "\n";
    return $m[0][1];
};
var_dump(preg_replace_callback('/./', $replace, 'ab', -1, $count, PREG_OFFSET_CAPTURE), $count);
try {
    array_map(static fn($v) => throw new RuntimeException($v), ['stop']);
} catch (RuntimeException $e) {
    echo $e->getMessage(), ' ', $e->getTrace()[1]['function'], "\n";
}
unset($e);
var_dump(json_last_error(), transformRows($upper, ['after']));

// Release the temporary closure last, including the object it captured.
class CaptureMarker {
    public function __destruct() {
        echo "released ", json_last_error(), "\n";
    }
}
function predicate(CaptureMarker $marker): Closure {
    return static fn($v) => $marker && $v;
}
var_dump(array_filter([0, 1], predicate(new CaptureMarker)));
var_dump(array_filter(array: [0, 1], callback: null), json_last_error());
