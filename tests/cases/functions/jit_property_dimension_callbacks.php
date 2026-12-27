<?php
class OffsetLog implements ArrayAccess {
    public array $values = [];
    public int $writes = 0;
    public int $removals = 0;

    public function offsetSet(mixed $key, mixed $value): void {
        ++$this->writes;
        if ($value === 101) throw new RuntimeException('write');
        $this->values[$key ?? 'tail'] = $value;
    }
    public function offsetUnset(mixed $key): void {
        ++$this->removals;
        if ($key === 113) throw new RuntimeException('unset');
        unset($this->values[$key]);
    }
    public function offsetGet(mixed $key): mixed { return $this->values[$key]; }
    public function offsetExists(mixed $key): bool { return isset($this->values[$key]); }
}

class OffsetOwner {
    public function __construct(public ArrayAccess $items) {}
    public function update($key) {
        $this->items[] = $key;
        $this->items[$key] = 2;
        $this->items[$key] += 3;
        unset($this->items[$key]);
    }
}
function writeLocal($owner, $value) {
    $owner->items['local'] = $value;
    unset($owner->items['local']);
}

$log = new OffsetLog();
$owner = new OffsetOwner($log);
for ($i = 0; $i < 150; ++$i) {
    try {
        $owner->update($i);
        writeLocal($owner, $i);
    } catch (RuntimeException $e) {
        echo $i, ' ', $e->getMessage(), ' ', $e->getTrace()[1]['function'], "\n";
    }
}
var_dump($log->writes, $log->removals, $log->values);
