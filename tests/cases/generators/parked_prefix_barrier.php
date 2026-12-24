<?php
function observePrefix(int $n): int {
    echo implode('/', array_column(debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS), 'function')), "\n";
    return $n;
}
function prefixLeaf(): Generator {
    $n = 0;
    yield 'first';
    ++$n;
    yield 'second';
    yield observePrefix($n);
    ++$n;
    yield 'third';
    return $n;
}
function prefixRelay(Generator $source): Generator {
    return yield from $source;
}
$root = prefixRelay(prefixRelay(prefixLeaf()));
foreach ($root as $key => $value) echo $key, ' ', $value, "\n";
var_dump($root->getReturn());
