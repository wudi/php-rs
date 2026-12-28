<?php
// Cross a timer poll inside a single argument list. A nested call precedes
// the sends, and the property read after the poll can reenter or throw.
final class PollSource {
    public int $reads = 0;
    public int $starts = 0;
    public bool $fail = false;

    public function start() { return ++$this->starts; }

    public function __get($key) {
        ++$this->reads;
        if ($this->fail) throw new LogicException($key);
        return $this->starts;
    }
}

$source = new PollSource;
$inspect = static function ($first, ...$args) {
    $end = array_pop($args);
    return [$first, count($args), array_sum($args), $end];
};
$sends = str_repeat('$value, ', 1025);
$run = eval('return static function ($fn, $src, $value) {
    return $fn($src->start(), ' . $sends . '$src->tail);
};');
for ($i = 1; $i <= 16; ++$i) {
    $result = $run($inspect, $source, $i);
}
var_dump($result);
$source->fail = true;
try {
    $run($inspect, $source, 17);
} catch (LogicException $e) {
    echo $e->getMessage(), "\n";
}
$source->fail = false;
var_dump($run($inspect, $source, 18), $source->starts, $source->reads);
