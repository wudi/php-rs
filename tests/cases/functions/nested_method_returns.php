<?php
declare(strict_types=1);

// VM-initiated methods must read the live property on each call.
class Entries implements Countable, Iterator {
    public mixed $size = 1;
    private int $position = 0;
    public function count(): int { return $this->size; }
    public function current(): string { return 'item'; }
    public function key(): int { return $this->position; }
    public function valid(): bool { return $this->position === 0; }
    public function next(): void { ++$this->position; }
    public function rewind(): void { $this->position = 0; }
    public function __get($name): int {
        echo $name, ' ', debug_backtrace()[1]['function'], "\n";
        return 8;
    }
}
$entries = new Entries;
for ($i = 0; $i < 100; ++$i) {
    $entries->size = $i;
    $row = [count($entries), iterator_to_array($entries)];
}
var_dump($row);
$alias =& $entries->size;
$alias = 12;
var_dump(count($entries));
$alias = 'invalid';
try {
    count($entries);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
unset($entries->size);
var_dump(count($entries));

class DefaultCount implements Countable {
    public function count(int $step = 7): int {
        return $step + func_num_args();
    }
}
var_dump(count(new DefaultCount));

// A destructor queued by a builtin output replacement sees that builtin.
class Released {
    public function __destruct() {
        foreach (debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS) as $frame) {
            echo $frame['function'], "\n";
        }
        echo json_encode([1, 2]), "\n";
    }
}
$matches = new Released;
preg_match('/x/', 'x', $matches);
var_dump($matches);
