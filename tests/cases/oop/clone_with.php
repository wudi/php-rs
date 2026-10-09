<?php
class M {
    public function __construct(public int $c) {}
    public function dup(int $x): M { return clone($this, ["c" => $this->c + $x]); }
}
$m = new M(10);
echo $m->dup(5)->c, "|";
$n = clone($m, ["c" => 99]);
echo $n->c, "|", $m->c, "\n";
try { clone($m, ["z" => 1]); } catch (Error $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
$w = clone($m);
echo $w->c, "\n";
