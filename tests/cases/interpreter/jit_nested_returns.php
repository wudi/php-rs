<?php
class ResultReader {
    public function read($values, $key) {
        static $calls = 0;
        ++$calls;
        if ($key < 0) {
            throw new LogicException("read $calls");
        }
        return $values[$key];
    }
}
class ChildReader extends ResultReader {}
class OtherReader {
    public function read($values, $key) {
        static $calls = 0;
        return [++$calls, $values[$key]];
    }
}

function forward($reader, $values, $key) {
    return $reader->read($values, $key);
}

class OnReturn {
    public static int $released = 0;
    public function __construct(private bool $fail) {}
    public function __destruct() {
        $nested = forward(new ChildReader, ['inside'], 0);
        ++self::$released;
        if ($this->fail) {
            throw new RuntimeException($nested);
        }
    }
}
function guarded($values, $fail) {
    $local = new OnReturn($fail);
    return $values[0];
}

$readers = [new ChildReader, new OtherReader];
$value = ['outside'];
$values = [$value];
$sum = 0;
for ($i = 0; $i < 120; ++$i) {
    if ($i === 100) {
        $values[0] = &$value;
    }
    $result = forward($readers[$i % 2], $values, 0);
    $sum += count($result);
    $copy = guarded($values, false);
    $copy[] = $i;
}
var_dump($sum, $result, $copy, $value);
try {
    forward($readers[0], $values, -1);
} catch (LogicException $e) {
    echo $e->getMessage(), "\n";
}
try {
    $copy = guarded($values, true);
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
}
var_dump($copy, OnReturn::$released, forward($readers[0], $values, 0));
