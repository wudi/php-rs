<?php
declare(strict_types=1);

final class TextMapper {
    public function decoder(): Closure {
        return fn(string $s): string => rawurldecode($s);
    }
}

$owner = new TextMapper;
$decode = $owner->decoder();
$input = ["%00a", "é%2B", '%ff', 'x+y'];
for ($i = 0; $i < 120; ++$i) {
    $decoded = array_map($decode, $input);
}
var_dump(array_map('bin2hex', $decoded), $input);
$empty = [17 => 'deleted'];
unset($empty[17]);
$mapped = array_map($decode, $empty);
$mapped[] = 'after';
var_dump($mapped);
$alias = '%61';
$values = ['%62', &$alias, 23];
var_dump(array_map($decode, $values));
$copy = array_map(null, $values);
$alias = 'new';
var_dump($copy, array_map(null, [1, 2], [3]));
try {
    array_map($decode, ['%61', '%62', []]);
} catch (TypeError $e) {
    var_dump(array_column($e->getTrace(), 'function'));
}

$scalars = ['z' => '0', -2 => true, 5 => null, 8 => "a\0b", 'last' => 0.0];
var_dump(array_filter($scalars), array_filter($scalars, null, ARRAY_FILTER_USE_KEY));
set_error_handler(static function ($level) {
    $trace = debug_backtrace();
    var_dump($level, $trace[1]['function'], count($trace[1]['args']));
    return true;
});
var_dump(array_keys(array_filter([1, NAN, 0])));
restore_error_handler();

$seen = [];
$cb = static function (int $n) use (&$seen): bool {
    $frame = debug_backtrace(0, 2)[1];
    $seen[] = [$n, $frame['function'], count($frame['args'])];
    if ($n === 3) throw new LogicException('stop');
    return $n % 2 !== 0;
};
foreach (['map', 'filter'] as $kind) {
    try {
        if ($kind === 'map') array_map($cb, ['1', '3', '5']);
        else array_filter(['1', '3', '5'], $cb);
    } catch (LogicException $e) {
        echo $e->getMessage(), "\n";
    }
}
var_dump(array_filter(callback: $cb, array: ['1', '2'], mode: 0), $seen);
$counter = 1;
$refs = [&$counter, &$counter];
var_dump(array_filter($refs, static function ($v) use (&$counter) {
    ++$counter;
    return $v === 1;
}), $counter);
