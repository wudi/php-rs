<?php
// The single argument is read by value, even if the original bucket is an alias.
$shared = 'before';
$input = [&$shared, 'removed'];
unset($input[1]);
next($input);
$mapped = array_map(static function ($value) use (&$shared) {
    $shared = 'after';
    return $value;
}, $input);
$mapped[] = 'new';
var_dump($mapped, $input, key($input), ReflectionReference::fromArrayElement($mapped, 0));

// A lone live bucket can have a nonzero physical position or a noninteger key.
$one = ['removed' => 0, 0 => 'zero'];
unset($one['removed']);
$identity = static fn($value) => $value;
foreach ([$one, [0 => null], [false], [17], [1.5], [[2]], [new stdClass],
          [1 => 'one'], ['00' => 'text'], [-1 => 'negative']] as $row) {
    $result = array_map($identity, $row);
    $result[] = 'tail';
    var_dump($result);
}
try {
    array_map(static function ($value) { throw new RuntimeException($value); }, ['stop']);
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
}

// Rejection can end an empty, singleton or longer prefix. The suffix keeps its keys.
foreach ([0, 1, 2, 7, 8, 10, 11] as $reject) {
    $seen = [];
    $values = array_filter(range(0, 10), static function ($value) use (&$seen, $reject) {
        $seen[] = $value;
        return $value !== $reject;
    });
    $values[] = 'next';
    echo json_encode([$seen, key($values), $values]), "\n";
}
$saved = null;
$kept = array_filter(explode(':', 'one:two:three:four'), static function ($v) use (&$saved) {
    if ($v === 'two') $saved = debug_backtrace(0, 2)[1]['args'][0];
    return $v !== 'four';
});
$kept[0] = 'changed';
$kept[] = 'replacement';
var_dump($kept, $saved);
