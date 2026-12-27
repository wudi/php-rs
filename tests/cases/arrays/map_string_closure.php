<?php
function mapValues($transform, $values) {
    return array_map($transform, $values);
}

$decode = static fn($v): string => rawurldecode((string) $v);
$upper = static fn(string $v): string => strtoupper($v);
$input = ['a+b', '%00', '%2f'];
for ($i = 0; $i < 120; ++$i) {
    mapValues($decode, $input);
    mapValues($upper, $input);
}
foreach ([$input, [], ['%41'], [1 => 'a', 4 => 'b'], ['key' => 'x', 3 => '%2f']] as $row) {
    var_dump(mapValues($decode, $row), mapValues($upper, $row));
}

class TextValue {
    public function __toString(): string {
        echo "convert\n";
        return '%2B';
    }
}
$alias = '%41';
$source = ['a', &$alias, new TextValue, 33];
var_dump(mapValues($decode, $source), $alias);
try {
    mapValues($upper, ['ok', []]);
} catch (TypeError $e) {
    var_dump(array_column($e->getTrace(), 'function'));
}
try {
    mapValues(static fn($v): array => strtolower($v), $input);
} catch (TypeError $e) {
    echo "return type\n";
}
var_dump(mapValues($upper, $input));

set_error_handler(static function ($level, $message) {
    echo str_contains($message, 'must be passed by reference') ? "by reference\n" : "$message\n";
    return true;
});
var_dump(mapValues(static fn(&$v): string => strtoupper($v), $input), $input);
restore_error_handler();

// A callback kept by the caller is released as a possible GC root even
// when the builtin and callback can both finish without creating a frame.
gc_collect_cycles();
$before = gc_status()['roots'];
array_map($upper, $input);
var_dump(gc_status()['roots'] - $before);
