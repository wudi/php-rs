<?php
function copyStrings(string $bytes): array {
    $packed = str_split($bytes);
    $packed[] = '';
    $copy = $packed;
    unset($copy[1]);
    $sparse = $copy;
    $sparse[1] = 'restored';
    $copy[2] .= '!';
    $hash = array_combine($packed, array_reverse($packed));
    $snapshot = $hash;
    $alias =& $hash[$bytes[0]];
    $copy[] =& $alias;
    $other = $copy;
    $other[] = $alias;
    $alias = str_repeat('q', 4);
    unset($hash[$bytes[1]]);
    $hash[] = $bytes[2];
    return [$packed, $copy, $sparse, $hash, $snapshot, $other, [$alias]];
}

for ($i = 0; $i < 200; ++$i) $result = copyStrings("a0\0b");
var_dump($result);
