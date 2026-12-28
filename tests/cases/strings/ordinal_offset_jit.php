<?php
function byteAt($input, $index) {
    return ord($input[$index]);
}
function edges($text) {
    return [ord($text[0]), ord($text[-1]), bin2hex($text[-2])];
}
$binary = "\0\x80\xff";
$total = 0;
for ($i = 0; $i < 120; ++$i) {
    $total += byteAt($binary, $i % 6 - 3);
    $last = edges($binary);
}
var_dump($total, $last);
set_error_handler(function ($level, $message) {
    echo "$level $message\n";
    return true;
});
foreach ([-4, 3, '1', '1x', 1.25, false, PHP_INT_MAX] as $index) {
    try {
        var_dump(byteAt($binary, $index));
    } catch (Throwable $e) {
        echo get_class($e), ': ', $e->getMessage(), "\n";
    }
}
var_dump(byteAt('', -1), byteAt([1 => 'Z'], 1));
class Bytes implements ArrayAccess {
    public function offsetExists($offset): bool { return true; }
    public function offsetGet($offset): mixed { echo "read $offset\n"; return "Q"; }
    public function offsetSet($offset, $value): void {}
    public function offsetUnset($offset): void {}
}
var_dump(byteAt(new Bytes(), -1));
restore_error_handler();
