<?php
// The cold branch must move the temporary into the materialized child.
class ReceiverLeaf {
    public function value(int $i): int {
        if ($i === 201) {
            ob_start();
            debug_zval_dump($this);
            preg_match('/refcount\(\d+\)/', ob_get_clean(), $m);
            echo $m[0], "\n";
            echo implode(' ', array_column(debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS, 3), 'function')), "\n";
        }
        if ($i === 202) throw new Exception('leaf');
        if ($i === 203) return Fiber::suspend('suspended');
        return $i + 1;
    }

    public function same(): static { return $this; }
}
class ReceiverMiddle {
    public function __construct(public ReceiverLeaf $leaf) {}
    public function forward($i) { return $this->leaf->same()->value($i) + 10; }
}
class ReceiverOuter {
    public function __construct(public ReceiverMiddle $middle) {}
    public function run($i) { return $this->middle->forward($i) + 100; }
}
$outer = new ReceiverOuter(new ReceiverMiddle(new ReceiverLeaf));
for ($i = 0; $i <= 201; ++$i) $result = $outer->run($i);
echo "$result\n";
try { $outer->run(202); }
catch (Throwable $e) { echo $e->getMessage(), "\n"; }
$fiber = new Fiber(fn() => $outer->run(203));
echo $fiber->start(), "\n";
unset($outer);
$fiber->resume(4);
echo $fiber->getReturn(), "\n";

class Transient {
    public static int $calls = 0;

    public function __construct(public int $id) {}
    public function read(): int { return $this->id + 1; }
    public function __destruct() {
        ++self::$calls;
        if ($this->id >= 200) echo "drop $this->id\n";
        if ($this->id === 201) throw new Exception('release');
    }
}
function createReceiver($i) { return new Transient($i); }
function consumeReceiver($i) {
    $result = createReceiver($i)->read();
    return $result + 5;
}
for ($i = 0; $i < 203; ++$i) {
    try {
        $result = consumeReceiver($i);
        if ($i >= 200) echo "result $result\n";
    } catch (Exception $e) { echo $e->getMessage(), "\n"; }
}
echo Transient::$calls, "\n";
