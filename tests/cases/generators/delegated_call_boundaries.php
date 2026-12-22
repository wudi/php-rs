<?php
function inspectDelegation(int $n) {
    echo $n, ' ', implode('/', array_column(debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS), 'function')), "\n";
    if ($n === 2) throw new LogicException('stop');
    return $n;
}
function delegatedValues() {
    try {
        yield 'first';
        yield inspectDelegation(1);
        $sent = yield 'again';
        yield $sent;
        yield inspectDelegation(2);
    } catch (LogicException $e) {
        yield $e->getMessage();
    } finally {
        echo "leaf cleanup\n";
    }
    return 'complete';
}
function delegateValues($inner, $level) {
    try {
        return yield from $inner;
    } finally {
        echo "cleanup $level\n";
    }
}
foreach ([1, 5, 12] as $depth) {
    $root = $leaf = delegatedValues();
    for ($i = 0; $i < $depth; ++$i) $root = delegateValues($root, $i);
    foreach ($root as $key => $value) {
        echo $key, ' ', $value, "\n";
        if ($value === 'again') {
            var_dump($root->send('sent'));
        }
    }
    var_dump($root->getReturn());
}
$shared = delegatedValues();
$a = delegateValues($shared, 20);
$b = delegateValues($shared, 21);
$a->rewind();
$b->rewind();
$a->next();
var_dump($b->current());
$b->throw(new LogicException('injected'));
var_dump($a->current());
$b->next();
$a->next();
var_dump($a->getReturn(), $b->getReturn());
