<?php
class PairEntry {
    public function __construct(public string $value) {}
    public function read(): string { return $this->value; }
}
class UpperPairEntry extends PairEntry {
    public function read(): string { return strtoupper($this->value); }
}
class FinalPairEntry extends PairEntry {
    public function __destruct() { echo 'drop ', $this->value, "\n"; }
}
function pairWalk($rows, &$last, $bind = false, $mutate = false) {
    static $visits = 0;
    ++$visits;
    if ($bind) $key =& $last;
    $out = [];
    foreach ($rows as $key => $row) {
        $v = $row->read();
        $out[] = [$key, $v];
        if ($mutate && $key === 'a') unset($rows[2]);
        if ($mutate && $key === 'pause') Fiber::suspend($v);
    }
    return $out;
}
function pairSource($a, $b) {
    yield 'key' => $a;
    yield 6 => $b;
    throw new RuntimeException('end');
}
$a = new PairEntry('a');
$b = new PairEntry('b');
$it = new ArrayIterator(['a' => $a, 2 => $a, 9 => $b]);
for ($i = 0; $i < 160; ++$i) $v = pairWalk($it, $last);
var_dump($v, pairWalk($it, $last, true, true), $last);
$ref = new UpperPairEntry('c');
$rows = [$a, $b, &$ref, $a];
unset($rows[1]);
var_dump(pairWalk($rows, $last, true), $last);
try {
    pairWalk(pairSource($a, $b), $last, true);
} catch (RuntimeException $e) {
    echo $e->getMessage(), ':', $last, "\n";
}
$paused = new ArrayIterator(['first' => $a, 'pause' => new FinalPairEntry('x'), 'last' => $b]);
$fiber = new Fiber(function () use ($paused) {
    return pairWalk($paused, $unused, false, true);
});
var_dump($fiber->start());
unset($paused['pause']);
$fiber->resume();
var_dump($fiber->getReturn());
unset($fiber, $paused);
$weak = WeakReference::create($a);
unset($e, $rows, $it, $a);
var_dump($weak->get());
