<?php
declare(strict_types=1);

class Counter {
    public int $v = 0;
    public function inc(int $d): void {
        $this->v += $d;
    }
    public function get(): int {
        return $this->v;
    }
}

class FlexCounter {
    public $v = 0;
    public function inc(int $d): void {
        $this->v += $d;
    }
}

class HookedCounter {
    public int $v = 0 {
        set(int $x) => $x * 2;
    }
    public function inc(int $d): void {
        $this->v += $d;
    }
}

// 1. Hot direct property loop (AssignObjOp, PreIncObj, FetchObjR)
$c = new Counter();
for ($i = 0; $i < 2000; $i++) {
    $c->v += 2;
    $c->v++;
}
echo "direct=", $c->v, "\n";

// 2. Monomorphic method inlining loop (`inc` and `get`)
$c2 = new Counter();
$acc = 0;
for ($i = 0; $i < 2000; $i++) {
    $c2->inc(3);
    $acc += $c2->get();
}
echo "method=", $c2->v, " acc=$acc\n";

// 3. Overflow deopt inside untyped FlexCounter::inc (promotes to float!)
$f = new FlexCounter();
$f->v = PHP_INT_MAX - 50;
for ($i = 0; $i < 100; $i++) {
    $f->inc(1);
}
var_dump($f->v);

// 4. Overflow deopt inside typed Counter::inc (throws TypeError!)
$t = new Counter();
$t->v = PHP_INT_MAX - 50;
try {
    for ($i = 0; $i < 100; $i++) {
        $t->inc(1);
    }
} catch (TypeError $e) {
    echo "typed_of=TypeError\n";
}

// 5. Property hook must NEVER be bypassed by JIT
$h = new HookedCounter();
for ($i = 0; $i < 10; $i++) {
    $h->inc(1);
}
echo "hooked=", $h->v, "\n";
