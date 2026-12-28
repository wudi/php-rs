<?php
declare(strict_types=1);
namespace Nullary;

function json_last_error() { return 'local'; }
function inspectCaller($arg = 10) {
    return [func_num_args(), func_get_args(), debug_backtrace()[0]['function'], $arg];
}
function nullary() {
    return [\json_last_error(), \gettype(\time()), \is_array(\hrtime()), \array_keys([])];
}
function fail() {
    return \array_pop();
}
function nested($value) {
    return \array_merge([$value], [\json_last_error()], \func_get_args());
}

for ($i = 0; $i < 200; ++$i) {
    \json_decode('{');
    $result = nullary();
    $caller = inspectCaller();
    $args = nested($i);
    \json_decode('null');
    if (\json_last_error() !== 0) echo "bad reset\n";
}
var_dump($result, $caller, $args, inspectCaller(4, 5), json_last_error());
for ($i = 0; $i < 2; ++$i) {
    try {
        fail();
    } catch (\ArgumentCountError $e) {
        echo $e->getMessage(), "\n";
        var_dump(array_column($e->getTrace(), 'function'));
    }
}

$dynamic = 'json_last_error';
var_dump($dynamic(), \json_last_error(...[]));
$array = [3, 1];
\sort($array);
var_dump($array, \array_slice(array: $array, offset: 1), \json_last_error());

class Marker {
    public function __construct(private string $name) {}
    public function __destruct() { echo $this->name, "\n"; }
}
function consume(...$values) { echo "entered\n"; }
try {
    consume(new Marker('first'), \json_last_error(), new Marker('second'), fail());
} catch (\ArgumentCountError $e) {
    echo "caught\n";
}
