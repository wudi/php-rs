<?php
class Slots {
    public $a = [], $b = [], $c = [];
    public function write($value) {
        return $this->a = $this->b = $this->c = $value;
    }
    public function reset() {
        $this->a = $this->b = $this->c = [];
    }
}
class Observer {
    public function __destruct() {
        echo "released\n";
    }
}
$s = new Slots();
for ($i = 0; $i < 120; ++$i) {
    $s->reset();
    $copy = $s->write([$i]);
}
$s->a[] = 'a';
$s->b[] = 'b';
var_dump($copy, $s->a, $s->b, $s->c);
$alias =& $s->b;
$s->write(str_repeat('v', 20));
var_dump($alias, $s->c);
$s->c = [new Observer()];
$s->reset();
var_dump($alias, $s->a, $s->c);
class HookedSlots extends Slots {
    public $c {
        set { echo "hook\n"; $this->c = [$value]; }
    }
}
$hooked = new HookedSlots();
var_dump($hooked->write(42), $hooked->a, $hooked->b, $hooked->c);
