<?php
// Join overlapping slices, including individual bytes of a UTF-8 sequence.
function joinSlices(string $source, int $left, int $right): string {
    $a = substr($source, 1, $left);
    $b = substr($source, 2, $right);
    return $a . $b;
}

$bytes = "x\0é\xff\0abc";
$keys = [];
foreach ([0, 1, 2, 3, 4, 7] as $left) {
    foreach ([0, 1, 2, 3, 4] as $right) {
        $key = joinSlices($bytes, $left, $right);
        $keys[$key] = [$left, $right];
        $saved = $key;
        $key .= '!';
        echo bin2hex($saved), ' ', bin2hex($key), ' ', (int) isset($keys[$key]), "\n";
    }
}
foreach ($keys as $key => [$left, $right]) {
    $copy = joinSlices($bytes, $left, $right);
    var_dump($copy === $key, $keys[$copy] === [$left, $right]);
}
