<?php
// Exercise both spans, self-append and cached binary keys across copy widths.
foreach ([0, 1, 2, 3, 4, 7, 8, 15, 16, 32, 33, 48, 63, 64, 65, 17000] as $n) {
    $prefix = substr(str_repeat("ab\0\xff", 1 + intdiv($n, 4)), 0, $n);
    $suffix = str_repeat('z', $n);
    $key = $prefix . $suffix;
    $map = [$key => $n];
    $alias = $key;
    $key .= $key;
    $key .= '!';
    $values = [$alias, 42, $key, null, $alias, 'x', $prefix];
    unset($values[1]);
    $copy = $values;
    $copy[0] .= $suffix;
    unset($values, $copy);
    var_dump($n, $map[$alias], isset($map[$key]), strlen($key), crc32($key));
}
$valid = str_repeat('é', 24);
$alias = $valid;
$valid .= "\xff";
var_dump(preg_match('//u', $alias), preg_match('//u', $valid), preg_last_error());

// Check both the transferred buffer and a large substring with inline bytes.
function checkLastRelease(bool $slice) {
    $before = memory_get_usage();
    $text = str_repeat('ab', 20000);
    if ($slice) {
        $text = substr($text, 0, -1);
    }
    $alias = $text;
    $held = memory_get_usage();
    unset($text);
    $shared = memory_get_usage();
    unset($alias);
    $after = memory_get_usage();
    var_dump($held > $before, $shared === $held, $after === $before);
}
checkLastRelease(false);
checkLastRelease(true);
