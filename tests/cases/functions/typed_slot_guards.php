<?php
declare(strict_types=1);

interface GuardMarker {}
final class GuardItem implements GuardMarker {
    public function __construct(public $value) {}
    public function read(): int { return $this->value; }
    public function __invoke(): int { return $this->value + 1; }
}
final class OtherItem implements GuardMarker {}

function passNumber(int|float $n, ?int $offset = 1): int|float {
    return $n + ($offset ?? 0);
}
function passChoice(string|array|null $value = []): string|array|null {
    return $value;
}
function passMarker(GuardMarker|int $item): GuardMarker|int { return $item; }
function passCallback(callable $fn): callable { return $fn; }
function checkResult($value): int { return $value; }
function readItem(GuardItem $item): int { return $item->read(); }
function checkTemporary($value): bool { return is_array(passChoice($value)); }

$item = new GuardItem(7);
$total = 0;
for ($i = 0; $i < 500; ++$i) {
    $total += passNumber($i) + checkResult($i) + readItem($item);
    $total += passCallback($item)() + (passMarker($item) === $item);
    $total += checkTemporary([$i]) + checkTemporary('x');
}
echo $total, "\n";
var_dump(passNumber(1.25, null), passNumber(5, -1), passChoice(), passChoice(null));
$other = new OtherItem;
var_dump(passMarker($other) === $other, passMarker(12), passCallback('strlen')('abc'));
$row = [1];
$alias =& $row;
$copy = passChoice($alias);
$copy[] = 2;
var_dump($row, $copy);

foreach ([
    fn() => passNumber(),
    fn() => passNumber('4'),
    fn() => passNumber(1, '2'),
    fn() => passChoice(false),
    fn() => passMarker(new stdClass),
    fn() => passCallback($other),
    fn() => checkResult('8'),
    fn() => readItem(new GuardItem([])),
] as $call) {
    try { var_dump($call()); }
    catch (TypeError $error) { echo get_class($error), "\n"; }
}
var_dump(passNumber(2), readItem($item), checkTemporary('ok'));
