<?php
function ladder(Generator $inner, int $level): Generator {
    try {
        return yield from $inner;
    } finally {
        echo "exit $level\n";
    }
}
function leaf(int $v): Generator {
    yield $v;
    yield $v * 2;
    yield $v - 1;
    echo 'args ', json_encode(func_get_args()), "\n";
    echo 'trace ', implode(',', array_column(debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS), 'function')), "\n";
    $sent = yield 'send';
    return $sent;
}
function unrelated(): Generator {
    for ($i = 0; $i < 6; ++$i) yield $i;
}
foreach ([1, 4, 16] as $depth) {
    $root = $source = leaf(5);
    for ($i = 0; $i < $depth; ++$i) $root = ladder($root, $i);
    $other = unrelated();
    $other->rewind();
    $root->rewind();
    echo $root->current(), "\n";
    $other->next();
    $root->next();
    echo $root->current(), "\n";
    $trace = new ReflectionGenerator($root);
    echo count($trace->getTrace(DEBUG_BACKTRACE_IGNORE_ARGS)), ' ', (int)($trace->getExecutingGenerator() === $source), "\n";
    $root->next();
    echo $root->current(), "\n";
    $root->next();
    echo $root->current(), "\n";
    $root->send('done');
    echo $root->getReturn(), "\n";
}
