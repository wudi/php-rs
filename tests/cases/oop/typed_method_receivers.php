<?php
interface ReceiverMarker {}
class RootReceiver {}
trait ReceiverOperations {
    function viaTrait(): self { return $this; }
}
class ReceiverBase extends RootReceiver implements ReceiverMarker {
    use ReceiverOperations;
    public int $value = 0;
    public array $items = ['key' => 7, 'absent' => null, '2' => 11];
    function change(int $value): static { $this->value = $value; return $this; }
    function assign(int $value): self { $this->value = $value; return $this; }
    function update(int $value): void { $this->value = $value; }
    function identity(): self { return $this; }
    function late(): static { return $this; }
    function parentType(): parent { return $this; }
    function contract(): ReceiverMarker { return $this; }
    function invalid(): stdClass { return $this; }
    function wrongSetter(int $value): stdClass { $this->value = $value; return $this; }
    function exists(string|int $key): bool { return isset($this->items[$key]); }
    function lookup(string|int $key): int { return $this->items[$key] ?? -1; }
}
class ReceiverChild extends ReceiverBase {}
function testReceiver(ReceiverBase $row) {
    foreach ([1, 2, '3', 4] as $n) {
        $row->update($n);
        var_dump($row->value, $row->assign($n) === $row, $row->change($n) === $row);
        var_dump($row->identity() === $row, $row->late() === $row, $row->viaTrait() === $row);
        var_dump($row->parentType() === $row, $row->contract() === $row);
        try { $row->invalid(); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
        try { $row->wrongSetter(99); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
        var_dump($row->value);
    }
    $alias =& $row->value;
    $row->assign(77);
    var_dump($alias);
    foreach (['key', '2', 2, 'absent', 'missing', false] as $key) {
        var_dump($row->exists($key), $row->lookup($key));
    }
}
testReceiver(new ReceiverBase);
testReceiver(new ReceiverChild);
