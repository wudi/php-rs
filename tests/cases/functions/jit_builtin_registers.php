<?php
declare(strict_types=1);

function transform($s, $needle, $replacement) {
    $trimmed = trim($s);
    $found = str_contains($trimmed, $needle);
    return [$found, str_replace($needle, $replacement, $trimmed)];
}
function nested($s, $suffix) {
    return str_ends_with(strtoupper($s ?? 'empty'), $suffix ?? 'Y');
}
function repeated($s) {
    return str_replace($s, $s, $s);
}

for ($i = 0; $i < 150; ++$i) {
    $result = transform(' abc ', 'b', '!');
    $matches = nested('abc', 'BC');
    $copy = repeated('same');
}
var_dump($result, $matches, $copy, nested(null, null), nested("a\0z", "\0Z"));
var_dump(transform(' aabb ', 'b', 'long string'));
foreach ([[[], 'a', 'b'], ['abc', [], 'b'], ['abc', 'a', new stdClass()]] as $args) {
    try { transform(...$args); }
    catch (TypeError $e) { echo $e->getMessage(), "\n"; }
}
