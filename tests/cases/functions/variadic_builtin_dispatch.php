<?php
// Warm a positional variadic site, then change its argument shapes.
function overlay($first, $second, $third) {
    return array_replace($first, $second, $third);
}

$value = 'shared';
$replacements = [7 => 'new', 3 => 'hole', 'alias' => &$value, '07' => 'string'];
unset($replacements[3]);
$base = [7 => 'old', -1 => 'negative', 'alias' => 'local'];
for ($i = 0; $i < 150; ++$i) {
    $result = overlay($base, $replacements, [8 => 'last']);
}
$result['alias'] = 'changed';
$result[7] = 'detached';
$result[] = 'appended';
var_dump($base, $replacements, $result, $value);
var_dump(array_replace(...[$base, [], $base]), array_replace(array: $base));
try {
    overlay($base, [], false);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
try {
    array_replace($base, extra: []);
} catch (ArgumentCountError $e) {
    echo $e->getMessage(), "\n";
}

// Conversion and by-reference outputs must still use normal argument parsing.
class TextValue {
    public function __toString(): string {
        throw new RuntimeException('conversion');
    }
}
try {
    printf('%s', new TextValue);
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
}
var_dump(sscanf('12 34', '%d %d', $x, $y), $x, $y);
var_dump(array_map(null, [1, 2], [3], [4, 5]));

function temporaryArray(&$value) {
    $a = [4 => &$value, 12 => 'removed', 'middle' => 'keep'];
    unset($a[12]);
    next($a);
    return $a;
}
$temporary = array_replace(temporaryArray($value), [], []);
$temporary[4] = 'written';
$temporary[] = 'next';
var_dump(key($temporary), $temporary, $value);
