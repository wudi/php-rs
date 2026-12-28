<?php
function findStrict($needle, $values) {
    return [in_array($needle, $values, true), array_search($needle, $values, true)];
}

foreach ([0, 1, 2, 3, 4, 5, 7, 8, 9, 12, 15, 16, 17, 32, 65] as $length) {
    $needle = substr(str_repeat("a\0\xff", 22), 0, $length);
    $near = [];
    for ($i = 0; $i < $length; ++$i) {
        $other = $needle;
        $other[$i] = 'b';
        $near[] = $other;
    }
    $live = hex2bin(bin2hex($needle));
    $packed = [...$near, &$live, $needle];
    $mixed = ['removed' => $needle, ...$near, '01' => &$live, -2 => $needle];
    unset($mixed['removed']);
    for ($i = 0; $i < 20; ++$i) {
        $hit = findStrict($needle, $packed);
        $miss = findStrict($needle, $near);
    }
    echo json_encode([$length, $hit, $miss, findStrict($needle, $mixed)]), "\n";
    $live = PHP_INT_MIN;
    unset($packed[$length + 1]);
    echo json_encode([findStrict($needle, $packed), findStrict($needle, $mixed),
        findStrict(PHP_INT_MIN, $packed), findStrict((string) PHP_INT_MIN, $mixed)]), "\n";
}
