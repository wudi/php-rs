<?php
// A pending constructor must keep the allocated result and any earlier sends.
class SampleSource {
    public int $reads = 0;
    function read($mode) {
        ++$this->reads;
        if ($mode === 'suspend') return Fiber::suspend($this->reads);
        if ($mode === 'fail') throw new Exception('read');
        return $mode;
    }
}
class SampleResult {
    private function __construct(public string $label, public int $value, public int $scale) {
        if ($value < 0) throw new Exception('construct');
    }
    static function make($source, $mode, $scale) {
        return new self('item', $source->read($mode), $scale);
    }
}
class DerivedResult extends SampleResult {}
$source = new SampleSource;
for ($i = 0; $i < 180; ++$i) {
    $sample = SampleResult::make($source, $i, 4);
}
var_dump($sample, $source->reads);
foreach (['fail', -1, [], '42'] as $mode) {
    try {
        var_dump(DerivedResult::make($source, $mode, 5));
    } catch (Throwable $e) {
        echo $e::class, ' ', $e->getTrace()[0]['function'], "\n";
    }
}
$fiber = new Fiber(fn() => SampleResult::make($source, 'suspend', 6));
var_dump($fiber->start());
$fiber->resume(7);
var_dump($fiber->getReturn()->value, $source->reads);
$magic = new class {
    function __call($name, $args) { echo $name, "\n"; return $args[0] + 1; }
};
var_dump(SampleResult::make($magic, 8, 2)->value);
