<?php
// `foreach ($this as $k => &$v)` is legal ($this is a read of the object),
// while `$this` as the *value* stays a compile error ("Cannot re-assign $this").
class C {
    public $a = 1;
    public $b = 2;
    function m() {
        foreach ($this as $k => &$v) {
            $v = "changed.$k";
        }
        foreach ($this as $k => $v) {
            echo "$k=$v\n";
        }
        $x = &$this;
        echo $x === $this ? "same\n" : "diff\n";
    }
}
(new C)->m();

// the object's live property table is iterated: properties added by the body
// are visited too
#[AllowDynamicProperties]
class D {
    public $a = 1;
}
$o = new D;
$n = 0;
foreach ($o as &$v) {
    $o->{"p$n"} = "added$n";
    if (++$n > 3) {
        break;
    }
}
var_dump($o);