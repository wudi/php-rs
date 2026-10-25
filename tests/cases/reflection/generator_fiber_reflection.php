<?php
// ReflectionGenerator / ReflectionFiber stack accessors.
function foo()
{
    yield 1;
    yield 2;
}
function bar()
{
    yield from foo();
}
$gen = bar();
$gen->valid();
$ref = new ReflectionGenerator($gen);
echo "line: ", $ref->getExecutingLine(), "\n";
echo "file: ", basename($ref->getExecutingFile()), "\n";
var_dump($ref->getExecutingGenerator() === $gen);
foreach ($ref->getTrace() as $f) {
    echo $f['function'], " @ ", $f['line'] ?? '-', "\n";
}

function empty_gen()
{
    return;
    yield;
}
$e = empty_gen();
$re = new ReflectionGenerator($e);
var_dump($re->isClosed());
$e->valid();
var_dump($re->isClosed());
try {
    $re->getExecutingLine();
} catch (ReflectionException $ex) {
    echo $ex->getMessage(), "\n";
}

$fiber = new Fiber(function () {
    Fiber::suspend(1);
});
$rf = new ReflectionFiber($fiber);
foreach (['getTrace', 'getExecutingFile', 'getExecutingLine'] as $m) {
    try {
        $rf->$m();
    } catch (Error $ex) {
        echo $ex->getMessage(), "\n";
    }
}
$fiber->start();
echo "fiber line: ", $rf->getExecutingLine(), "\n";
echo "fiber file: ", basename($rf->getExecutingFile()), "\n";
echo "callable: ", get_debug_type($rf->getCallable()), "\n";
$fiber->resume();
try {
    $rf->getCallable();
} catch (Error $ex) {
    echo $ex->getMessage(), "\n";
}
