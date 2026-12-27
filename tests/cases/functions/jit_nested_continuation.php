<?php
// A nested send must keep its result, pending target and literal prefix
// if the child or the outer argument checks require a real frame.
final class SourceForSend {
    public int $calls = 0;
    function read($mode): array {
        ++$this->calls;
        if ($mode === 'pause') return Fiber::suspend($this->calls);
        if ($mode === 'throw') throw new RuntimeException('inside');
        if (is_array($mode)) return $mode;
        return ['a', 'b'];
    }
}
function combineSend($a, $b, $c) { return [$a, $b, $c]; }
function nestedFunction($s, $m, $c) { return combineSend(7, $s->read($m), $c); }
function nestedBuiltin($s, $m) { return implode('/', $s->read($m)); }
class DispatchForSend {
    public string $tag = 'instance';
    function accept($a, $b) { return [$this->tag, $a, $b]; }
    function wrap($s, $m) { return $this->accept(9, $s->read($m)); }
    static function collect($a, $b) { return [$a, $b]; }
    static function run($s, $m) { return self::collect(3, $s->read($m)); }
}
class ChildForSend extends DispatchForSend {}
$s = new SourceForSend;
$receiver = new ChildForSend;
for ($i = 0; $i < 200; ++$i) {
    $a = nestedFunction($s, '', 'end');
    $b = nestedBuiltin($s, '');
    $c = DispatchForSend::run($s, '');
    $d = $receiver->wrap($s, '');
}
var_dump($s->calls, $a, $b, $c, $d, ChildForSend::run($s, ''));
foreach ([
    fn($m) => nestedFunction($s, $m, 'end'),
    fn($m) => nestedBuiltin($s, $m),
    fn($m) => DispatchForSend::run($s, $m),
    fn($m) => $receiver->wrap($s, $m),
] as $run) {
    try { $run('throw'); }
    catch (RuntimeException $e) {
        echo $e->getMessage(), ' ', $e->getTrace()[1]['function'], "\n";
    }
    $fiber = new Fiber(fn() => $run('pause'));
    var_dump($fiber->start());
    $fiber->resume(['r', 's']);
    var_dump($fiber->getReturn());
}
// A pure builtin probe must miss here after read() has incremented the counter.
$value = new class {
    function __toString() { echo "converted\n"; return 'x'; }
};
var_dump(nestedBuiltin($s, [$value]), $s->calls);
$copy = $s->read('');
$copy[] = 'changed';
var_dump($s->read(''), $copy);

// A missing suffix operand is diagnosed only after the inner call runs.
function readWithSuffix($s, $defined) {
    if ($defined) $suffix = 'ok';
    return combineSend(5, $s->read(''), $suffix);
}
for ($i = 0; $i < 150; ++$i) readWithSuffix($s, true);
set_error_handler(function ($level, $message) use ($s) {
    echo $s->calls, ' ', $message, "\n";
    return true;
});
var_dump(readWithSuffix($s, false), $s->calls);
restore_error_handler();
