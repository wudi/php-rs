<?php
declare(strict_types=1);

function widened_constant(): float { return 4; }
function wrong_literal(): int { return '7'; }
function fallthrough(bool $take): mixed { if ($take) return 4; }
function &return_after_finally(&$value): int {
    try { return $value; }
    finally { $value = 'replaced'; }
}
class LoweringBase {
    public function value(): int { return 1; }
}
class LoweringChild extends LoweringBase {
    public function value(): int { return 2; }
}
class LoweringTemp extends LoweringBase {
    public function __destruct() { echo "release\n"; }
}
function by_reference(&$n) { ++$n; }
function difference($n) { return $n - 0; }
function read_lowered(LoweringBase $o) { return $o->value(); }

$cases = [
    'widen' => fn() => widened_constant(),
    'strict' => fn() => wrong_literal(),
    'fallthrough' => fn() => fallthrough(false),
    'finally' => function () {
        $n = 5;
        try { $r =& return_after_finally($n); }
        finally { var_dump($n); }
    },
    'override' => fn() => [read_lowered(new LoweringBase), read_lowered(new LoweringChild)],
    'temporary' => fn() => (new LoweringTemp)->value(),
    'reference' => function () { $n = 1; by_reference($n); return $n; },
    'cast' => function () { $n = 1; by_reference((int)$n); return $n; },
    'string' => fn() => difference('12'),
    'array' => fn() => difference([]),
    'reflection' => fn() => (string)(new ReflectionFunction('widened_constant'))->getReturnType(),
    'closure' => function () { $f = static fn(): int => 7; return $f(); },
];
foreach ($cases as $case => $run) {
    if (isset($argv[1]) && $case !== $argv[1]) continue;
    echo "$case\n";
    try { var_dump($run()); }
    catch (Throwable $e) { echo get_class($e), ' ', $e->getMessage(), "\n"; }
}
