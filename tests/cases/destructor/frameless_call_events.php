<?php
class OwnedChild {
    public function __construct(private int $id) {}
    public function __destruct() {
        echo "drop $this->id\n";
        if ($this->id === 2) throw new Exception("child");
    }
}
class TemporaryReader {
    public function __construct(public int $id, private OwnedChild $child) {}
    public function read(): int { return $this->id; }
    public function enabled(): bool { return $this->id !== 0; }
}
function observeResult($prefix, $result) {
    echo "$prefix $result\n";
}
function testReader() {
    for ($i = 0; $i < 5; ++$i) {
        try {
            observeResult('value', (new TemporaryReader($i, new OwnedChild($i)))->read());
        } catch (Exception $e) {
            echo "caught ", $e->getMessage(), "\n";
        }
        if ((new TemporaryReader($i, new OwnedChild($i + 5)))->enabled()) echo "active\n";
        (new TemporaryReader($i, new OwnedChild($i + 10)))->read();
    }
}
testReader();
