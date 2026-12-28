<?php
declare(strict_types=1);

class FrameMarker {
    public static int $dropped = 0;
    function __construct(public int $value) {}
    function __destruct() { ++self::$dropped; }
}

class Branch {
    public static int $entered = 0;
    public static int $finished = 0;
    public static int $dropped = 0;
    public int $total;

    function __construct(public readonly int $level, public FrameMarker $marker, $mode) {
        ++self::$entered;
        $alias = $marker;
        $locals = [$marker, "level-$level", [$level]];
        if ($level > 0) {
            $child = new self($level - 1, $alias, $mode);
            $this->total = $child->total + $locals[2][0];
        } else {
            if ($mode === 'throw') throw new RuntimeException("leaf {$marker->value}");
            if ($mode === 'suspend') $marker->value += Fiber::suspend($marker->value);
            // A cold dynamic call must resume after the earlier side effects.
            if (is_callable($mode)) $mode($marker);
            $this->total = $marker->value;
        }
        ++self::$finished;
    }

    function __destruct() { ++self::$dropped; }
}

function buildBranch(int $depth, $mode, string $class = Branch::class): int {
    // Keep a framed caller with a dynamic NEW and adjacent positional sends.
    static $calls = 0;
    ++$calls;
    $marker = new FrameMarker(7);
    $root = new $class($depth, $marker, $mode);
    return $root->total;
}
function reportCounts(): void {
    echo Branch::$entered, '/', Branch::$finished, '/', Branch::$dropped, '/', FrameMarker::$dropped, "\n";
}
for ($i = 0; $i < 96; ++$i) $value = buildBranch(2, null);
var_dump($value, buildBranch(35, null));
reportCounts();
try {
    buildBranch(30, 'throw');
} catch (RuntimeException $e) {
    echo $e->getMessage(), ' ', $e->getTrace()[0]['function'], "\n";
}
reportCounts();
var_dump(buildBranch(3, function ($marker) { $marker->value *= 3; }));
$fiber = new Fiber(fn() => buildBranch(2, 'suspend'));
var_dump($fiber->start());
var_dump(buildBranch(1, null));
$fiber->resume(5);
var_dump($fiber->getReturn());
reportCounts();
