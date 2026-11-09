<?php
// A method that reads no $this, called_scope or static property can be JIT
// compiled even when invoked on an object (call.this is Some). A literal
// `Foo::bar()` static call is lowered to a cross-function compiled call.

class Helper {
    // pure scalar method: no $this anywhere in the body
    public function scale($x, $k = 3) { return $x * $k + 1; }

    public static function twice($x) { return $x + $x; }

    // reads $this -> must stay interpreted
    private $n = 7;
    public function with_this() { return $this->n + 1; }
}

class Other {
    // static call chain: Other::via() -> Helper::twice()
    public static function via($x) { return Helper::twice($x) + 5; }
    public function chain($x) { return Other::via($x) * 2; }
}

$h = new Helper();
$o = new Other();

// warm up so the JIT entries are built (DEOPT_LIMIT allows retries)
$n = 0;
for ($i = 0; $i < 40000; $i++) {
    $n += $h->scale($i % 17);          // instance method, no $this
    $n += Helper::twice($i % 5);        // static method
    $n += Other::via($i % 7);           // static call inside a method
    $n += $o->chain($i % 3);            // instance method with a static call
}
var_dump($n);

// exact results for a few inputs (parity, not just the loop sum)
foreach ([0, 1, 2, 7, -3] as $x) {
    var_dump($h->scale($x));
    var_dump($h->scale($x, 10));
    var_dump(Helper::twice($x));
    var_dump(Other::via($x));
    var_dump($o->chain($x));
    var_dump($h->with_this());          // interpreted, reads $this
}

// default-arg + static-call combination
var_dump($h->scale(4));
var_dump(Helper::twice(21));
echo "done\n";
