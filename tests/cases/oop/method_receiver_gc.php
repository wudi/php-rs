<?php
class Owner {
    public int $x = 1;
    function read() { return $this->x; }
    function plus($n) { return $this->x + $n; }
}
for ($i=0; $i<5; ++$i) {
    $a = new Owner;
    gc_collect_cycles();
    $roots = gc_status()['roots'];
    $a->read();
    echo gc_status()['roots'] - $roots, ' ';
    gc_collect_cycles();
    $roots = gc_status()['roots'];
    $a->plus(2);
    echo gc_status()['roots'] - $roots, "\n";
}
