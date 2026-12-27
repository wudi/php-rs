<?php
function rotateKeys(array $values, string $prefix): array {
    $seen = [];
    foreach ($values as $key => $value) {
        $seen[] = $key;
        if (count($seen) === 1) {
            unset($values[$key]);
            $values[$prefix . substr($key, strlen($prefix))] = $value;
        } elseif (count($seen) === 3) {
            unset($values[$key]);
            break;
        }
    }
    return [$seen, array_keys($values), array_key_exists('01', $values),
        array_key_exists('1', $values), array_key_exists($prefix . 'a', $values)];
}

foreach (["a\0", "longer\0prefix"] as $prefix) {
    $row = [$prefix . 'a' => null, '01' => false, 'gone' => 8, '1' => 9, 'tail' => 10];
    unset($row['gone']);
    for ($i = 0; $i < 200; ++$i) {
        $result = rotateKeys($row, $prefix);
    }
    var_dump($result, array_keys($row));
}

function compareCase(string $left, string $right): bool {
    switch ($left) {
        case $right: return true;
        default: return false;
    }
}
foreach ([[' 1', '1'], ['+1', '1'], ['.5', '0.5'], ["\v-1", '-1.0'],
          ['1e2', '100'], ['a', 'A'], ["a\0", "a\0"]] as [$left, $right]) {
    var_dump(compareCase($left, $right));
}
