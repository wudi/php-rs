<?php
$rows = [
    'first' => ['ok' => true, 'n' => 2.0, 'kind' => 'a'],
    7 => [],
    9 => ['ok' => false, 'n' => NAN, 'kind' => 'b'],
    'later' => ['ok' => true, 'n' => 8.5, 'kind' => 'a'],
    -1 => ['ok' => true, 'n' => INF, 'kind' => null],
];
unset($rows[7]);
$both = fn($v) => $v['ok'] && $v['n'] >= 2.0;
$either = fn($v) => $v['ok'] || $v['n'] < 3.0;
foreach ([fn($v) => $v['ok'], $both, $either, fn($v) => $v['kind'] === 'a',
          fn($v) => $v['kind'] !== 'b' && $v['n'] > 2.0, fn($v) => $v['n'] <= 2.0,
          fn($v) => $v['n'] > 1.0 && $v['n'] < 8.5, fn(array $v): bool => $v['ok']] as $test) {
    foreach ([0, ARRAY_FILTER_USE_BOTH] as $mode) {
        for ($i = 0; $i < 32; ++$i) $out = array_filter($rows, $test, $mode);
        echo json_encode(array_keys($out)), "\n";
    }
}
$filtered = array_filter($rows, $both);
$filtered['first']['ok'] = false;
$filtered[] = [];
var_dump($rows['first']['ok'], array_key_last($filtered));
$ints = [[0, PHP_INT_MAX], [1, PHP_INT_MAX - 1], [1, -1], [1, 0]];
var_dump(array_keys(array_filter($ints, fn($v) => $v['1'] < PHP_INT_MAX)));
var_dump(array_keys(array_filter($ints, fn($v) => $v[0] && $v[1] >= 0)));
var_dump(array_filter(['ax' => 1, '0b' => 2], fn($key) => $key[0], ARRAY_FILTER_USE_KEY));
var_dump(array_keys(array_filter($rows, fn($v, $k) => $v['ok'] && $k !== -1, ARRAY_FILTER_USE_BOTH)));

set_error_handler(function ($level, $message) {
    echo $level, ' ', $message, "\n";
    return true;
});
$input = [['ok' => true, 'n' => 5.0], ['ok' => false], ['ok' => true], ['ok' => true, 'n' => '7']];
var_dump(array_keys(array_filter($input, $both, ARRAY_FILTER_USE_BOTH)));
var_dump(array_keys(array_filter([['ok' => true], ['ok' => false]], $either)));
$ref = 3.0;
$input[2]['n'] = &$ref;
$input[3]['n'] = null;
var_dump(array_keys(array_filter($input, $both)));
$input[3] = &$input[0];
var_dump(array_keys(array_filter($input, $both)));
var_dump(array_keys(array_filter($rows, fn(&$v) => $v['ok'])));
restore_error_handler();

$sideEffects = 0;
$callback = function ($v) use (&$sideEffects) { ++$sideEffects; return $v['ok']; };
var_dump(array_keys(array_filter($rows, $callback)), $sideEffects);
$throwing = new class extends ArrayObject {
    public function offsetGet(mixed $key): mixed { echo $key, "\n"; throw new Exception('caught'); }
};
try {
    array_filter([['ok' => true, 'n' => 2.0], $throwing], $both);
} catch (Exception $e) { echo $e->getMessage(), "\n"; }
$work = new Fiber(fn() => array_filter($rows, $both));
$work->start();
var_dump(array_keys($work->getReturn()));

$typed = fn(array $v): bool => $v['ok'] && $v['n'] >= 2.0;
$strict = fn(array $v): bool => $v['kind'] === 'a';
foreach ([$typed, $strict] as $test) {
    var_dump(array_keys(array_filter($rows, $test, ARRAY_FILTER_USE_BOTH)));
    try {
        array_filter([$rows['first'], 'not a row'], $test);
    } catch (TypeError $e) { echo get_class($e), "\n"; }
}
try {
    array_filter([['ok' => true], ['ok' => []]], fn(array $v): bool => $v['ok']);
} catch (TypeError $e) { echo get_class($e), "\n"; }
