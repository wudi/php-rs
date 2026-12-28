<?php
declare(strict_types=1);

// Reenter the same internal frames while the outer call owns a pending SEND.
final class DispatchRows implements IteratorAggregate {
    public function __construct(private array $rows) {}

    public function getIterator(): Traversable {
        return new ArrayIterator($this->rows);
    }

    public function descend(int $depth, string $tag): string {
        if ($depth > 0) {
            return $this->descend($depth - 1, $tag) . $depth;
        }
        if ($tag === 'stop') {
            throw new RuntimeException($tag);
        }
        if ($tag === 'trace') {
            trigger_error($tag);
        }
        return $tag;
    }

    public function collect(int &$n, string $tag = 'base', ...$rest): array {
        return [++$n, $tag, $rest];
    }
}

$rows = new DispatchRows(['abc', 'de']);
$method = new ReflectionMethod($rows, 'descend');
for ($i = 0; $i < 128; ++$i) {
    $result = [];
    foreach ($rows as $key => $value) {
        $result[$key] = $method->invoke($rows, 2, $value);
    }
}
var_dump($result);

set_error_handler(static function (int $level, string $message): bool {
    echo $message, "\n";
    foreach (debug_backtrace() as $frame) {
        if (in_array($frame['function'], ['descend', 'invoke', 'array_map'], true)) {
            echo $frame['function'], '/', count($frame['args']), "\n";
        }
    }
    var_dump((new ArrayIterator(['inner']))->offsetGet(0));
    return true;
});
try {
    array_map(static fn($tag) => $method->invoke($rows, 2, $tag), ['trace', 'stop']);
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
}
restore_error_handler();

$collect = new ReflectionMethod($rows, 'collect');
$n = 7;
var_dump($collect->invokeArgs($rows, [&$n, 'extra' => 42]), $n);
try {
    (new ArrayIterator([]))->seek('1');
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}

$fiber = new Fiber(static function () use ($rows, &$n) {
    return $rows->collect($n, implode(',', array_map(static function ($v) {
        return $v . Fiber::suspend($v);
    }, ['left', 'right'])), key: $n);
});
var_dump($fiber->start());
var_dump($method->invoke($rows, 1, 'middle'), $fiber->resume('!'));
var_dump($collect->invokeArgs($rows, [&$n, 'tag' => 'outside']));
$fiber->resume('?');
var_dump($fiber->getReturn(), $n);
