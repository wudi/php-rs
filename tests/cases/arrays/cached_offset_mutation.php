<?php
// A cached string offset can become an integer offset after a byte write.
function inspectOffsets(array $rows, string $key) {
    for ($i = 0; $i < 2; ++$i) {
        var_dump(array_key_exists($key, $rows), $rows[$key] ?? 'absent');
    }
}

foreach (['23', '2345678', '0000000'] as $suffix) {
    $key = 'x' . $suffix;
    $rows = [$key => 'named', '1' . $suffix => 'positive', '-' . $suffix => 'negative'];
    inspectOffsets($rows, $key);
    $saved = $key;
    $key[0] = '1';
    inspectOffsets($rows, $key);
    inspectOffsets($rows, $saved);
    $key[0] = 'x';
    inspectOffsets($rows, $key);
    $key[0] = '-';
    inspectOffsets($rows, $key);
    $key .= "\0";
    inspectOffsets($rows, $key);
}
