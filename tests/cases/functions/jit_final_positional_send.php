<?php
class Destination {
    public int $calls = 0;
    public function apply($first, &$last) {
        ++$this->calls;
        $last += $first;
        if ($first < 0) throw new LogicException('called');
        return $last;
    }
}
class MagicDestination {
    public function __call($name, $args) { return [$name, $args]; }
}
function dispatchPending($factory, $input, &$last) {
    return $factory()->apply($input(), $last);
}
function collectPending($input, $callback) {
    return $callback($input(), 'tail');
}
$target = new Destination;
$factory = static fn() => $target;
$next = static fn() => 2;
$sum = 0;
$join = static fn($x, $y) => "$x-$y";
for ($i = 0; $i < 160; ++$i) {
    $result = dispatchPending($factory, $next, $sum);
    $text = collectPending($next, $join);
}
var_dump($result, $sum, $text);
foreach ([static fn() => -1, static fn() => throw new Exception('argument')] as $input) {
    try {
        dispatchPending($factory, $input, $sum);
    } catch (Exception $e) {
        echo $e->getMessage(), "\n";
    }
}
var_dump(dispatchPending(static fn() => new MagicDestination, $next, $sum));
var_dump(dispatchPending($factory, $next, $sum), $target->calls, $sum);
