<?php
class LeafReceiver {
    public int $value = 1;
    public array $items = ['x' => 1];

    function read(): int { return $this->value; }
    function ready(): bool { return $this->value === 1; }
    function lookup($k) { return $this->items[$k] ?? 0; }
    function constant() { return 1; }
    function update($v): void { $this->value = $v; }
    function change($v): static { $this->value = $v; return $this; }
    function observe() {
        $this->read();
        gc_collect_cycles();
        $before = gc_status()['roots'];
        $this->read();
        echo 'implicit ', gc_status()['roots'] - $before, "\n";
    }
}

function observeLeaf($name) {
    $row = new LeafReceiver;
    for ($i = 0; $i < 3; $i++) {
        gc_collect_cycles();
        $before = gc_status()['roots'];
        switch ($name) {
            case 'read': $row->read(); break;
            case 'ready': $row->ready(); break;
            case 'lookup': $row->lookup('x'); break;
            case 'constant': $row->constant(); break;
            case 'update': $row->update($i); break;
            case 'change': $row->change($i); break;
        }
        echo $name, ' ', gc_status()['roots'] - $before, "\n";
    }
}
foreach (['read', 'ready', 'lookup', 'constant', 'update', 'change'] as $name) {
    observeLeaf($name);
}
(new LeafReceiver)->observe();
