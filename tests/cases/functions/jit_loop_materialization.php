<?php
// Reuse the same caller across repeated child calls. A late property hook
// must see the right call site, receiver and foreach position exactly once.
final class Octet {
    function __construct(
        public $a, public $b, public $c, public $d,
        public $e, public $f, public $g, public $h
    ) {}
}
class PlainEntry {
    public int $value = 3;
}
class ObservedEntry {
    public int $hits = 0;
    public int $value {
        get {
            ++$this->hits;
            $trace = debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS, 3);
            echo $trace[1]['function'], '/', $trace[2]['function'], '/', $this->hits, "\n";
            if ($this->hits === 2) throw new RuntimeException('stop');
            return 7;
        }
    }
}
function readEntry($item) { return $item->value; }
class Accumulator {
    public $visits = 0;
    function walk($items, $transform) {
        $sum = 0;
        foreach ($items as $i => $item) {
            ++$this->visits;
            $row = new Octet($i, 2, 3, 4, 5, 6, 7, 8);
            $sum += $transform($row->a) + readEntry($item) + $row->h;
        }
        return $sum;
    }
}
$acc = new Accumulator;
$transform = static fn($i) => $i + 1;
$plain = new PlainEntry;
$observed = new ObservedEntry;
for ($i = 0; $i < 40; ++$i) $acc->walk([], $transform);
for ($i = 0; $i < 120; ++$i) $acc->walk([$plain, $plain], $transform);
$acc->visits = 0;
$items = [$plain, $observed, $plain];
var_dump($acc->walk($items, $transform), $acc->visits);
try {
    $acc->walk($items, $transform);
} catch (RuntimeException $e) {
    echo $e->getMessage(), '/', $acc->visits, "\n";
}
$alias =& $plain->value;
$alias = 11;
var_dump($acc->walk([$plain], $transform), $acc->visits);
