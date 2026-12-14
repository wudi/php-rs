<?php
namespace Probe;

function trim($input) { return "local:$input"; }
function suffix($input, $suffix) { return \str_ends_with($input, $suffix); }
function comparison($s, $needle, $offset, $length, $fold) {
    return \substr_compare($s, $needle, $offset, $length, $fold);
}
function queries($s, $needle) {
    \str_contains($s, $needle);
    return [
        trim($s),
        \trim($s),
        suffix($s, $needle),
        \strpos($s, $needle, 1),
        \strspn($s, "abc", 1, 4),
        comparison($s, 'BC', 1, 2, true),
        \str_contains(needle: $s, haystack: $needle),
        \join('-', \array_keys(['hello' => 1, 'world' => 2])),
    ];
}
for ($i = 0; $i < 512; ++$i) {
    $out = queries('abcab', 'ab');
    if ($i === 0 || $i === 511) var_dump($out);
}
var_dump(comparison('abcab', 'BC', 1, null, false));
try {
    comparison('abcab', 'BC', 100, 1, false);
} catch (\ValueError $e) {
    echo $e->getMessage(), "\n";
}
var_dump(suffix('123', 23), suffix('abc', 'z'));
