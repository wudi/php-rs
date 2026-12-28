<?php
declare(strict_types=1);

class Cell {
    public function __construct(public mixed $item) {}
    public function read(): mixed { return $this->item; }
    public function invert(): bool { return !$this->read(); }
}
class OtherCell extends Cell {
    public function read(): mixed { return $this->item; }
}
class ThrowingCell extends Cell {
    public function read(): mixed { throw new LogicException('read'); }
}

function choose($value, $fallback = 'default', $extra = 0) {
    return [$value ?: $fallback, !$value, $value && $extra];
}
function inspectCell(Cell $cell, $other) {
    $v = $cell->read();
    return [!$cell->read(), $cell->invert(), $cell->read() || $other,
            choose($v, 'empty', $other), $cell->read() === $v];
}
function framed(Cell $cell) {
    try {
        return $cell->read() ? choose($cell->read()) : choose(false, extra: true);
    } finally {
        ++$GLOBALS['visits'];
    }
}

$visits = 0;
$a = new Cell(true);
$b = new OtherCell(false);
$items = [false, true, null, 0, -3, 0.0, -0.0, 0.125, '', '0', "0\0",
          chr(0), str_repeat('x', 19), [], [0], new Cell(1), new stdClass];
for ($i = 0; $i < 300; ++$i) {
    $cell = $i % 2 ? $a : $b;
    $cell->item = $items[$i % count($items)];
    inspectCell($cell, $i % 3);
    framed($cell);
}
foreach ($items as $item) {
    $a->item = $item;
    [$neg, $self, $either, $chosen, $same] = inspectCell($a, false);
    $copy = framed($a);
    echo (int)$neg, (int)$self, (int)$either, (int)$same,
         (int)($chosen[0] === $item), (int)$chosen[1], (int)$chosen[2],
         (int)($copy[0] === $item), "\n";
}

// A reference invalidates a plain property read. The getter must still
// return a value snapshot and leave the alias usable across a fiber switch.
$alias =& $a->item;
$alias = '0';
$fiber = new Fiber(function () use ($a) {
    $first = $a->read();
    Fiber::suspend(inspectCell($a, false));
    return [$first, inspectCell($a, false)];
});
var_dump($fiber->start());
$alias = [1];
$fiber->resume();
var_dump($fiber->getReturn());
try { framed(new ThrowingCell(null)); }
catch (LogicException $e) { echo $e->getMessage(), " ", $visits, "\n"; }

// A consuming boolean conversion of a last owner must preserve destructor
// order and propagate an exception before committing either branch.
class LastOwner {
    public function __destruct() {
        echo "drop\n";
        throw new RuntimeException('released');
    }
}
$factory = static fn() => $GLOBALS['source'];
function testResult($factory) { return !$factory(); }
$source = 'x';
for ($i = 0; $i < 150; ++$i) testResult($factory);
foreach ([static fn() => new LastOwner, static fn() => [new LastOwner]] as $make) {
    try { var_dump(testResult($make)); }
    catch (RuntimeException $e) { echo $e->getMessage(), "\n"; }
}
