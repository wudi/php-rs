<?php
// Exercise observers while a delegated chain is suspended, resumed, sent to,
// and unwound by an exception.  The final section observes destruction after
// a fiber switch; output is intentionally plain for differential comparison.
function trace_leaf(array &$log): Generator
{
    $in = yield 'leaf-0';
    $log[] = 'send:' . (string)$in;
    try {
        yield 'leaf-1';
    } finally {
        $log[] = 'leaf-finally';
    }
    return 'leaf-return';
}

function trace_relay(array &$log, Generator $source): Generator
{
    try {
        $result = yield from $source;
        $log[] = 'relay-return:' . $result;
        return $result;
    } catch (Throwable $e) {
        $log[] = 'relay-throw:' . $e->getMessage();
        throw $e;
    }
}

function observer_chain(array &$log, int $depth): Generator
{
    $source = trace_leaf($log);
    for ($i = 0; $i < $depth; ++$i) $source = trace_relay($log, $source);
    yield from $source;
}

final class TraceDestructor
{
    public function __construct(private array &$events) {}
    public function __destruct() { $this->events[] = 'destructor'; }
}

function shared_observer(array &$log): void
{
    $source = trace_leaf($log);
    $a = trace_relay($log, $source);
    $b = trace_relay($log, $source);
    echo 'shared:', $a->current(), ':', $b->current(), "\n";
    $a->send('A');
    echo 'shared-valid:', $a->valid() ? '1' : '0', ':', $b->valid() ? '1' : '0', "\n";
}

$log = [];
$chain = observer_chain($log, 4);
echo 'trace:', $chain->current(), "\n";
$chain->send('x');
echo 'trace:', $chain->current(), "\n";
try {
    $chain->throw(new RuntimeException('boom'));
} catch (RuntimeException $e) {
    $log[] = 'caught:' . $e->getMessage();
}
echo 'throw-valid:', $chain->valid() ? '1' : '0', "\n";
shared_observer($log);

$events = [];
$fiber = new Fiber(function () use (&$events): void {
    $watch = new TraceDestructor($events);
    $g = observer_chain($events, 2);
    $g->rewind();
    $events[] = 'fiber:' . $g->current();
    Fiber::suspend('pause');
    $g = null;
    unset($watch);
    $events[] = 'fiber-dropped';
});
echo 'fiber:', $fiber->start(), "\n";
$fiber->resume();
echo implode(',', $log), "\n";
echo implode(',', $events), "\n";
