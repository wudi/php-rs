<?php
class NestedBase implements Countable {
    private string $name = 'base';
    public string $label {
        get => $this->name . ':' . static::class;
    }
    public function __toString(): string {
        return $this->label;
    }
    public function __get(string $name): mixed {
        return [$name, func_get_args(), (string) $this];
    }
    public function count(): int {
        return strlen($this->label);
    }
}
class NestedChild extends NestedBase {}
$obj = new NestedChild;
for ($i = 0; $i < 120; ++$i) {
    $row = [$obj->missing, count($obj), (string) $obj];
}
var_dump($row);

class NestedThrow {
    public function __toString(): string {
        throw new RuntimeException('conversion');
    }
    public function __destruct() {
        echo "destroyed\n";
    }
}
try {
    echo new NestedThrow;
} catch (RuntimeException $e) {
    var_dump($e->getMessage(), $e->getTrace()[0]['function']);
}
unset($e);
echo "done\n";
