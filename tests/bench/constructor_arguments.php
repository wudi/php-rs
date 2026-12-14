<?php
// iters: 200000
class StoredValue {
    public $value;
    function __construct($n, $offset = 1) { $this->value = $n + $offset; }
}
class InheritedValue extends StoredValue {}
class TypedValue {
    function __construct(public int $value) {}
}
class DefaultValue {
    public $value;
    function __construct() { $this->value = 1; }
}
class InitialValue {
    public $value = 1;
}
function measureConstruction($mode, $n) {
    $sum = 0;
    $start = hrtime(true);
    if ($mode === 'pair') {
        for ($i = 0; $i < $n; ++$i) $sum += (new StoredValue($i, 1))->value;
    } elseif ($mode === 'inherited') {
        for ($i = 0; $i < $n; ++$i) $sum += (new InheritedValue($i))->value;
    } elseif ($mode === 'typed') {
        for ($i = 1; $i <= $n; ++$i) $sum += (new TypedValue($i))->value;
    } elseif ($mode === 'expression') {
        for ($i = 0; $i < $n; ++$i) $sum += (new StoredValue($i + 1, 0))->value;
    } elseif ($mode === 'zero') {
        for ($i = 0; $i < $n; ++$i) $sum += (new DefaultValue)->value;
    } elseif ($mode === 'none') {
        for ($i = 0; $i < $n; ++$i) $sum += (new InitialValue)->value;
    } else {
        throw new InvalidArgumentException($mode);
    }
    $elapsed = hrtime(true) - $start;
    $expected = $mode === 'zero' || $mode === 'none' ? $n : intdiv($n * ($n + 1), 2);
    if ($sum !== $expected) throw new LogicException("Unexpected sum $sum");
    return $elapsed / $n;
}
$mode = $argv[1] ?? 'pair';
measureConstruction($mode, 400);
echo measureConstruction($mode, 200000), "\n";
