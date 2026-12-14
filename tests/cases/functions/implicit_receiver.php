<?php
class Chain {
    public function __construct(public int $x) {}
    private function add(int $v): int { return $this->x + $v; }
    public function stream(): Generator { yield $this->x; yield $this; }
    public function start(): Generator { return $this->stream(); }
    public function calls() {
        $name = 'add';
        for ($i = 0; $i < 4; ++$i) {
            gc_collect_cycles();
            $before = gc_status()['roots'];
            var_dump($this->add($i), $this->add($i + 1), $this->$name($i));
            echo 'implicit roots ', gc_status()['roots'] - $before, "\n";
        }
        $alias = $this;
        gc_collect_cycles();
        $before = gc_status()['roots'];
        var_dump($alias->add(1));
        echo 'explicit roots ', gc_status()['roots'] - $before, "\n";
    }
}
$row = new Chain(41);
$row->calls();
$weak = WeakReference::create($row);
$generator = $row->start();
unset($row);
var_dump($weak->get() !== null, $generator->current());
$generator->next();
var_dump($weak->get() === $generator->current());
unset($generator);
var_dump($weak->get());
