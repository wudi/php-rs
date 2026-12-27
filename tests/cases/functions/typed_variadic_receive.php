<?php
interface Item {}
class FirstItem implements Item {}
class SecondItem implements Item {}

function capture($head, Item|string|null ...$tail) {
    $snapshot = $tail;
    $tail[0] = 'edited';
    return [$snapshot, func_get_args(), debug_backtrace(0, 1)[0]['args']];
}

$one = new FirstItem;
$two = new SecondItem;
for ($i = 0; $i < 200; ++$i) {
    $result = capture(1, $one, $two, $one, 'text', null);
}
var_dump($result, capture(1), capture(1, $one, extra: $two));

class Converted {
    public function __toString(): string {
        echo "convert\n";
        return 'converted';
    }
}
var_dump(capture(1, $one, new Converted, 42));
try {
    capture(1, $one, $two, []);
} catch (TypeError $e) {
    echo explode(', called in ', $e->getMessage())[0], "\n";
}

function increment(int &...$values) {
    foreach ($values as &$value) ++$value;
    return func_get_args();
}
$x = 7;
var_dump(increment($x, $x), $x);
function runCallbacks(callable ...$callbacks) {
    foreach ($callbacks as $callback) echo $callback('abc'), "\n";
}
runCallbacks('strlen', static fn($v) => strtoupper($v));
try {
    runCallbacks('strlen', 'undefined_callback');
} catch (TypeError $e) {
    echo explode(', called in ', $e->getMessage())[0], "\n";
}
