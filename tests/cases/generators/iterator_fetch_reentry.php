<?php
class PausingCursor implements Iterator {
    private int $index = 0;

    public function rewind(): void { $this->index = 0; }
    public function valid(): bool { return $this->index < 3; }
    public function key(): int { return $this->index; }
    public function next(): void { ++$this->index; }
    public function current(): string {
        $suffix = Fiber::suspend($this->index);
        return "item-{$this->index}-$suffix";
    }
}

$fiber = new Fiber(function () {
    foreach (new PausingCursor as $key => $item) {
        echo $key, " ", $item, "\n";
    }
    return "done";
});
$next = $fiber->start();
while ($fiber->isSuspended()) {
    gc_collect_cycles();
    $next = $fiber->resume($next + 10);
}
echo $fiber->getReturn(), "\n";
