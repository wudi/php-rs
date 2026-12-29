<?php
class Box {
    function __construct(public $value) {}
    function bound() { return isset($this) && !empty($this); }
    static function unbound() { return isset($this) || !empty($this); }
}
function classify($v) {
    if (!isset($v)) return '-';
    if (empty($v)) return '0';
    return '+';
}
function probe($v) { return $v?->value?->value ?? 'missing'; }
function flags($v) { return [isset($v?->value), empty($v?->value)]; }
function silent() { return [isset($missing), empty($missing), $missing?->value ?? 'default']; }
function readLocal($set) {
    if ($set) $local = null;
    return $local?->value;
}
function indirect(&$v) { return [isset($v), empty($v), $v?->value]; }
function sideEffect(&$calls) { ++$calls; return 'value'; }
function nameRead($v, &$calls) { return $v?->{sideEffect($calls)}; }
$nested = new Box(new Box(8));
$empty = new Box(null);
$calls = 0;
for ($i = 0; $i < 150; ++$i) {
    $v = $i % 2 ? $nested : null;
    $tag = classify($v);
    $value = probe($v);
    $test = flags($v);
    silent();
    readLocal(true);
    $bound = $nested->bound();
    $unbound = Box::unbound();
    nameRead(null, $calls);
}
foreach ([null, false, 0, 0.0, '0', '', [], [0], 1, true, '00', $nested] as $input) {
    echo classify($input);
}
echo "\n", json_encode([$bound, $unbound, silent()]), "\n";
foreach ([null, $empty, $nested] as $input) {
    echo json_encode([probe($input), flags($input), indirect($input)]), "\n";
}
echo json_encode([nameRead(null, $calls), nameRead($nested, $calls), $calls]), "\n";
set_error_handler(function ($level, $message) { echo $message, "\n"; });
var_dump(readLocal(false));
restore_error_handler();
if (class_exists(SimpleXMLElement::class)) {
    class Element extends SimpleXMLElement {}
    $element = new Element('<root/>');
    echo classify($element), "\n";
}
