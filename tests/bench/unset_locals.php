<?php
// iters: 500000
function measureUnset($mode, $n) {
    $value = match ($mode) {
        'string' => str_repeat('a', 256),
        'integer' => 17,
        'null' => null,
        'array' => [1, 2],
        'object' => (object) ['id' => 1],
        'nested' => ['item' => (object) ['id' => 1]],
        default => throw new InvalidArgumentException($mode),
    };
    $start = hrtime(true);
    for ($i = 0; $i < $n; ++$i) {
        $copy = $value;
        unset($copy);
    }
    $elapsed = hrtime(true) - $start;
    if (array_key_exists('copy', get_defined_vars())) throw new LogicException("Still set");
    return $elapsed / $n;
}
$mode = $argv[1] ?? 'string';
measureUnset($mode, 1000);
echo measureUnset($mode, 500000), "\n";
