<?php
function atBoundary(int $depth): int {
    $calls = array_column(debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS), 'function');
    echo 'callers ', count(array_keys($calls, 'relayFrame')), ' ', $depth, "\n";
    return Fiber::suspend("pause");
}
function frameSource(int $depth): Generator {
    try {
        yield 'ready';
        yield atBoundary($depth);
        throw new RuntimeException('done');
    } finally {
        echo "source\n";
    }
}
function relayFrame(Generator $inner, int $level): Generator {
    try {
        return yield from $inner;
    } finally {
        echo $level, ' ';
    }
}
function advanceFrom(Generator $root, int $calls): void {
    if ($calls) advanceFrom($root, $calls - 1);
    else $root->next();
}
foreach ([2, 12, 37] as $depth) {
    $fiber = new Fiber(function () use ($depth) {
        $root = frameSource($depth);
        for ($i = 0; $i < $depth; ++$i) $root = relayFrame($root, $i);
        echo $root->current(), "\n";
        // Resume from a deeper caller so the same chain may need more stack.
        advanceFrom($root, $depth + 1);
        echo $root->current(), "\n";
        try {
            $root->next();
        } catch (RuntimeException $e) {
            echo $e->getMessage(), "\n";
        }
    });
    echo $fiber->start(), "\n";
    gc_collect_cycles();
    $fiber->resume(42);
}
