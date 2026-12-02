<?php
// iters: 1000000
class C { public $v = 1; function get() { return $this->v; } }
class Trivial { function get() { return 1; } }
class Other { function get() { return 1; } }
function get_one() { return 1; }

$mode = $argv[1] ?? 'property';
$first = $mode === 'property' ? new C() : new Trivial();
$second = $mode === 'alternating' ? new Other() : clone $first;
$n = 1000000;
$s = 0;
$t = hrtime(true);
if ($mode === 'property') {
    for ($i = 0; $i < $n; $i++) {
        $s = $s + $first->get();
    }
} else {
    // Both method cases use the same call site and rotate the same two objects.
    for ($i = 0; $i < $n; $i++) {
        $s = $s + ($mode === 'function' ? get_one() : $first->get());
        $swap = $first;
        $first = $second;
        $second = $swap;
    }
}
$elapsed = hrtime(true) - $t;
if ($s !== $n) {
    throw new LogicException("Unexpected benchmark result: $s");
}
echo $elapsed / $n, "\n";
