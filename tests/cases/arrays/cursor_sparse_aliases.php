<?php
function walkCopy(array $source) {
    static $calls = 0;
    $copy = $source;
    $keys = array_keys($source);
    unset($copy[$keys[1]], $copy[$keys[2]], $copy[$keys[4]]);
    $it = new ArrayIterator($copy);
    echo ++$calls, "\n";
    foreach ($it as $key => $value) {
        echo bin2hex((string) $key), "=", bin2hex($value), "\n";
        if ($key === $keys[0]) {
            unset($it[$keys[3]]);
            $it[] = $value . "\0é";
        }
    }
    foreach ($it as $value) echo bin2hex($value), " ";
    echo "\n", count($source), " ", count($copy), " ", bin2hex(end($source)), "\n";
}

$shared = "z\xff";
$packed = ["a", "b", "c", "d", "e", &$shared];
$mixed = ["a\0" => "a", -4 => "b", "λ" => "c", 20 => "d", 30 => "e", "last" => &$shared];
foreach ([$packed, $mixed] as $source) {
    walkCopy($source);
    $shared .= "\0";
    walkCopy($source);
}
