<?php
class TemporaryLocationInner implements ArrayAccess {
    public function __construct(private string $name) {}
    public function offsetExists(mixed $offset): bool { return true; }
    public function offsetGet(mixed $offset): mixed {
        echo "get ", $this->name, "\n";
        return 5;
    }
    public function offsetSet(mixed $offset, mixed $value): void {
        echo "set ", $this->name, " ", $value, "\n";
    }
    public function offsetUnset(mixed $offset): void {}
    public function __destruct() { echo "drop ", $this->name, "\n"; }
}
class TemporaryLocationOuter implements ArrayAccess {
    public function offsetExists(mixed $offset): bool { return true; }
    public function offsetGet(mixed $offset): mixed {
        return new TemporaryLocationInner($offset);
    }
    public function offsetSet(mixed $offset, mixed $value): void {}
    public function offsetUnset(mixed $offset): void {}
}
set_error_handler(static function (int $level, string $message): bool {
    echo $message, "\n";
    return true;
});
$outer = new TemporaryLocationOuter;
$outer['plain'][0] = 7;
$outer['compound'][0] += 2;
$inner = $outer['increment'];
var_dump(++$inner[0]);
unset($inner);
restore_error_handler();
echo "done\n";
