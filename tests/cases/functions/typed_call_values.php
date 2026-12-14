<?php
interface TypedMarker {}
class TypedInput implements TypedMarker {
    public function __construct(public $value) {}
    public function read(): TypedMarker|int|false|null { return $this->value; }
    public function set(TypedMarker|int|false|null $v): TypedMarker {
        $this->value = $v;
        return $this;
    }
}
class TypedOther implements TypedMarker {}
function typedRoundTrip(TypedMarker|int|false|null $value): TypedMarker|int|false|null {
    return $value;
}
function typedHole(int $first = 1, ?TypedMarker $item = null, true $last = true) {
    return [$first, $item === null, $last];
}
function typedReference(int|TypedMarker &$v): int|TypedMarker { return $v; }
function typedWiden(float $v): float { return $v; }
function typedCallable(callable|int $cb) { return is_int($cb) ? $cb : $cb(); }
function typedStrictFailure($v): false|TypedMarker { return $v; }
function typedLabel($v) { return is_object($v) ? get_class($v) : $v; }

$row = new TypedInput(null);
foreach ([1, false, null, new TypedOther, '17', new TypedInput(2), 0, new TypedOther] as $value) {
    $same = $row->set($value) === $row;
    var_dump($same, typedLabel($row->read()), typedLabel(typedRoundTrip($value)));
}
var_dump(typedHole(last: true), typedHole(item: $row), typedWiden(7));
$x = '34';
var_dump(typedReference($x), $x);
var_dump(typedCallable(5), typedCallable(static fn() => 'called'));
foreach ([[], new stdClass, new TypedOther, new stdClass] as $value) {
    try {
        var_dump(typedLabel(typedRoundTrip($value)));
    } catch (TypeError $e) {
        echo get_class($e), " argument\n";
    }
    try {
        var_dump(typedLabel(typedStrictFailure($value)));
    } catch (TypeError $e) {
        echo $e->getMessage(), "\n";
    }
}
