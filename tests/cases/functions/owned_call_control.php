<?php
function controlJoin(...$parts) { return implode('|', $parts); }
function controlGenerator() {
    return controlJoin('outer', controlJoin('inner', yield 'generator-pause', 'end'), 'tail');
}
$g = controlGenerator();
echo $g->current(), "\n";
$r = new ReflectionGenerator($g);
echo json_encode(array_column($r->getTrace(), 'function')), "\n";
unset($r);
$g->send('generator-value');
echo $g->getReturn(), "\n";
unset($g);
function controlFiberBody() {
    return controlJoin('fiber', controlJoin('inner', Fiber::suspend('fiber-pause'), 'end'), 'tail');
}
$f = new Fiber('controlFiberBody');
echo $f->start(), "\n";
$r = new ReflectionFiber($f);
echo json_encode(array_column($r->getTrace(), 'function')), "\n";
unset($r);
$f->resume('fiber-value');
echo $f->getReturn(), "\n";
unset($f);
class ControlPayload {
    function __construct(public string $name) {}
    function __destruct() { echo 'drop:', $this->name, "\n"; }
}
function controlThrow() { throw new Exception('argument failed'); }
try {
    controlJoin(new ControlPayload('outer'), controlJoin(new ControlPayload('inner'), controlThrow()));
} catch (Exception $e) { echo $e->getMessage(), "\n"; }
gc_collect_cycles();
echo "done\n";
function controlAbandon() {
    controlJoin(new ControlPayload('generator-outer'), controlJoin(new ControlPayload('generator-inner'), yield 'abandon-pause'));
}
$g = controlAbandon();
echo $g->current(), "\n";
unset($g);
gc_collect_cycles();
echo "abandoned\n";
