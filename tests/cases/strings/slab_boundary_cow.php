<?php
function splitOwners(string $input, int $length): array {
    $original = substr($input, 1, $length);
    $keyed = [$original => $original];
    $copy = $keyed;
    $copy[$original] .= "\0end";
    $copy[$original][0] = 'Z';
    $joined = $original . $original;
    return [strlen($joined), crc32($joined), crc32($keyed[$original]), crc32($copy[$original])];
}

$input = str_repeat("a\0\xff!", 4200);
foreach ([1, 7, 8, 9, 31, 32, 33, 3040, 3041, 4064, 4065, 6113, 8160, 12257, 16351, 16352, 16353] as $length) {
    echo implode(' ', splitOwners($input, $length)), "\n";
}
