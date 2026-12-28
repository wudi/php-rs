<?php
declare(strict_types=1);

interface Shape {}
interface Polygon extends Shape {}
class Element {}
class Box extends Element implements Polygon {}
class Dot extends Element implements Shape {}
class Bad {}
class Holder {
    public function __construct(public eLeMeNt $element, public sHaPe $shape) {}
}
class ChildHolder extends Holder {}
class OtherHolder extends Holder {}

function wrap($a, $b) {
    return new ChildHolder($a, $b);
}
function asElement(Element $value): Element {
    return $value;
}
function asShape(Shape|int $value): Shape|int {
    return $value;
}
function asBoth(Element&Shape $value) {
    return $value;
}

$box = new Box;
$dot = new Dot;
for ($i = 0; $i < 300; ++$i) {
    [$first, $second] = $i % 2 ? [$box, $dot] : [$dot, $box];
    $pair = wrap($first, $second);
    if (asElement($pair->element) !== $first || asShape($pair->shape) !== $second) {
        echo "wrong identity at $i\n";
    }
}
var_dump(asBoth($pair->shape) === $dot, asShape(42));
var_dump((new OtherHolder(shape: $dot, element: $box))->element === $box);
var_dump((new Holder(...[$dot, $box]))->shape === $box);
foreach ([[new Bad, $dot], [$box, new Element], [$box, null]] as [$first, $second]) {
    try {
        wrap($first, $second);
    } catch (TypeError $e) {
        echo $e->getMessage(), "\n";
        var_dump(array_column($e->getTrace(), 'function'));
    }
}

class Scoped extends Element {
    protected function __construct(public int $number = 3) {}
    public static function make(): self { return new self; }
    public function check(parent $a, self $b): parent { return $a; }
}
$scoped = Scoped::make();
var_dump($scoped->number, $scoped->check($dot, $scoped) === $dot);
try {
    new Scoped;
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
class AliasHolder {
    public function __construct(public int &$number) {}
}
$n = 2;
$alias = new AliasHolder($n);
$alias->number++;
var_dump($n);
