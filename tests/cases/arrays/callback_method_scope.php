<?php
class RowMapper {
    private $offset = 9;

    function map(int $x, $optional = 2) {
        return [$this->offset + $x + $optional, func_num_args(), func_get_args(), static::class];
    }

    function closure() {
        return fn($x) => $this->map($x);
    }

    static function trace($value) {
        return array_map(static fn($frame) => [$frame['function'], $frame['class'] ?? null],
            debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS));
    }
}
class DerivedMapper extends RowMapper {}
$mapper = new DerivedMapper;
$rows = [3, 'x' => 7, 13];
var_dump(array_map([$mapper, 'map'], $rows), array_map($mapper->closure(), $rows));
var_dump(array_map([DerivedMapper::class, 'trace'], [1]));
var_dump(array_map(static fn() => func_get_args(), $rows));
var_dump(array_map(static fn($x) => func_get_args(), $rows, [1, 2]));
var_dump(array_map(static fn($x, ...$others) => [$x, $others], $rows, [4, 5]));

class RowProxy {
    public function __call($name, $args) {
        return [$name, $args];
    }
}
var_dump(array_map([new RowProxy, 'read'], $rows));
function rowGenerator($n) { yield $n; }
foreach (array_map('rowGenerator', $rows) as $gen) var_dump($gen->current());
try {
    array_reduce($rows, static function ($sum, $n) {
        if ($n === 7) throw new Exception('stop');
        return $sum + $n;
    }, 0);
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
    var_dump(array_column($e->getTrace(), 'function'));
}
