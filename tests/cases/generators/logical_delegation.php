<?php
function printCallers(string $label, ?array $trace = null): void {
    $trace ??= debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS);
    echo $label, ' ', implode('/', array_column($trace, 'function')), "\n";
}
final class OnLeafExit {
    public function __destruct() { printCallers('cleanup'); }
}
function nestedStream(): Generator {
    yield 'nested';
    printCallers('nested');
    return 'nested return';
}
function inspectFiber(): void {
    printCallers('start');
    Fiber::suspend();
    printCallers('resume');
}
function streamLeaf(string $mode): Generator {
    global $root;
    yield 'one';
    $watch = new OnLeafExit();
    printCallers('active');
    if ($mode === 'throw') throw new LogicException('leaf');
    if ($mode === 'delegate') return yield from nestedStream();
    if ($mode === 'nested') {
        foreach (streamParent(nestedStream()) as $v) echo "sub $v\n";
    }
    if ($mode === 'fiber') {
        $fiber = new Fiber('inspectFiber');
        $fiber->start();
        $fiber->resume();
    }
    $reflection = new ReflectionGenerator($root);
    printCallers('reflection', $reflection->getTrace(DEBUG_BACKTRACE_IGNORE_ARGS));
    gc_collect_cycles();
    yield 'two';
    return 'end';
}
function streamParent(Generator $inner): Generator { return yield from $inner; }
function streamRoot(Generator $inner): Generator { return yield from $inner; }

foreach (['nested', 'delegate', 'throw', 'fiber'] as $mode) {
    echo "$mode\n";
    $root = streamRoot(streamParent(streamLeaf($mode)));
    try {
        foreach ($root as $v) echo "$v\n";
        var_dump($root->getReturn());
    } catch (LogicException $e) {
        printCallers($e->getMessage(), $e->getTrace());
    }
}

// The second root updates the leaf's reverse link. The first root resumes
// twice in a row, so its second call uses the cached path.
function sharedStream(): Generator {
    yield 1;
    yield 2;
    printCallers('shared');
    yield 3;
}
$shared = sharedStream();
$a = streamParent($shared);
$b = streamRoot($shared);
$a->rewind();
$b->rewind();
$a->next();
$a->next();
var_dump($b->current());

// Moving a parent frame must preserve both object identity and redaction.
function argumentLeaf(object $token): Generator {
    yield 'ready';
    $args = debug_backtrace()[1]['args'];
    var_dump($args[0] === $token, $args[1] instanceof SensitiveParameterValue);
    yield 'done';
}
function argumentParent(object $token, #[SensitiveParameter] string $secret): Generator {
    yield from argumentLeaf($token);
}
$arguments = argumentParent(new stdClass(), 'private');
$arguments->rewind();
$arguments->next();
var_dump($arguments->current());
