<?php
declare(strict_types=1);

// Exercise every short entry and the first longer frame. The return value
// can borrow the same payload as several slots being retired.
function zero() { return 0; }
function one($a) { return $a; }
function two($a, $b) { return $b; }
function three($a, $b, $c) { return $a; }
function four($a, $b, $c, $d) { return $c; }
function five($a, $b, $c, $d, $e) { return $b; }
function six($a, $b, $c, $d, $e, $f) { return $f; }
function seven($a, $b, $c, $d, $e, $f, $g) { return $d; }
function eight($a, $b, $c, $d, $e, $f, $g, $h) { return $e; }
function nine($a, $b, $c, $d, $e, $f, $g, $h, $i) { return $i; }

function sampleSlots($o, $s, $a) {
    return [
        zero(), one($s), two($s, $a), three($o, $a, $o) === $o,
        four($s, $s, $a, $a), five($a, $o, $s, $o, $s) === $o,
        six(true, null, 2.5, $o, $s, $s),
        seven($o, $s, $a, $a, 1, false, $s),
        eight($a, 2, $s, $o, $s, $a, $o, $s),
        nine($s, 1, $o, $s, $a, $a, $o, $s, $a)
    ];
}
class Release {
    function __construct(private string $id, private bool $fail = false) {}
    function __destruct() {
        echo $this->id, "\n";
        if ($this->fail) throw new RuntimeException('caught');
    }
}
function retire($first, $middle, $last) {
    return eight($first, $first, $middle, 3, 42, $last, $middle, $last);
}
$o = new stdClass;
$weak = WeakReference::create($o);
$s = str_repeat('q', 20);
$a = [$s];
for ($i = 0; $i < 180; ++$i) {
    $got = sampleSlots($o, $s, $a);
    retire($o, $o, $o);
}
$a[0] = 'detached';
var_dump($got);
$o->self = $o;
unset($o);
gc_collect_cycles();
var_dump($weak->get());

var_dump(eight('a', 2, [new Release('nested')], false, 5, new Release('later'), 7, 8));
try {
    retire(new Release('first'), new Release('middle', true), new Release('last'));
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
}
var_dump(retire(1, 2, 3), zero(), one('after'));
