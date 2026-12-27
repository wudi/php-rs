<?php
class ParentOptions {
    const INITIAL = 'left';
}
class Options extends ParentOptions {
    const LEFT = 'left', RIGHT = 'right';
    function accepts(string $key = parent::INITIAL): bool {
        return in_array($key, [self::LEFT, self::RIGHT], true);
    }
    function cut($text, $prefix) {
        return substr($text, strlen($prefix));
    }
}

function keepPair($pair) {
    $pair[0] = 'changed';
    return $pair;
}
function makePair($first, $second) {
    return keepPair([$first, $second]);
}
function send($callback, $items) { return $callback($items); }
function mapped($items, $n) {
    return send(static fn($values) => [$n, $values], array_values($items));
}
function update($callback, &$value) { $value = $callback($value); }
function mutate($n) {
    update(static fn($v) => $v + $n, $n);
    return $n;
}
function missing($present, $n) {
    if ($present) $value = $n;
    return send(static fn($v) => [$n, $v], $value);
}

$options = new Options();
for ($i = 0; $i < 150; ++$i) {
    $default = $options->accepts();
    $cut = $options->cut("a\0bc", "a\0");
    $pair = makePair($i, $i + 1);
    $mapped = mapped(['x' => $i], $i);
    $mutated = mutate($i);
    missing(true, $i);
}
var_dump($default, $options->accepts('other'), $cut, $pair, $mapped, $mutated);
var_dump(makePair([], (object)['a' => 1]));
foreach ([fn() => $options->cut('x', []), fn() => mapped(false, 1)] as $call) {
    try { $call(); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
}
set_error_handler(function ($n, $message) { echo $message, "\n"; });
var_dump(missing(false, 7));
restore_error_handler();

// The property read transfers its string owner into the packed argument.
class Payload {
    function __construct(public $text) {}
    function pass($n) { return inspectPair([$this->text, $n]); }
}
function inspectPair($pair) {
    if ($pair[1] === 0) debug_zval_dump($pair);
    return $pair;
}
$payload = new Payload(str_repeat('x', 23));
for ($i = 1; $i < 150; ++$i) $payload->pass($i);
$payload->pass(0);
