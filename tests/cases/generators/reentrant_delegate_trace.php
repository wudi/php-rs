<?php
// A failed resume must not insert the traversed prefix into its own trace.
function runningLeaf(): Generator {
    global $root;
    foreach ([1, 2] as $value) {
        try {
            $root->next();
        } catch (Error $e) {
            echo $e->getMessage(), ' ', implode('/', array_column($e->getTrace(), 'function')), "\n";
        }
        yield $value;
    }
    return 'done';
}
function relayRunning(Generator $inner): Generator { return yield from $inner; }
function runOuter(Generator $inner): Generator { return yield from $inner; }
$root = runOuter(relayRunning(runningLeaf()));
foreach ($root as $value) echo "$value\n";
var_dump($root->getReturn());
