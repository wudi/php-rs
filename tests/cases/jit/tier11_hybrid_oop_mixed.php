<?php

// Cranelift Tier-11 Hybrid JIT: mixed types, null, polymorphic objects,
// associative foreach, InitArray, New, preg_match, substr, type checks,
// isset/empty, strict/loose comparisons, nested calls, and exception handling.

class Node {
    public function __construct(
        public string $kind,
        public mixed $value,
        public ?Node $next = null,
    ) {}

    public function label(): string {
        return $this->kind . ':' . (is_scalar($this->value) ? (string)$this->value : gettype($this->value));
    }
}

function classifyAndWalk(array $records, ?string $prefix = null): array {
    $out = [];
    $count = 0;
    $nulls = 0;
    $strHits = 0;
    foreach ($records as $k => $row) {
        if (!is_array($row) || !isset($row['kind'])) {
            continue;
        }
        $v = $row['val'] ?? null;
        if ($v === null) {
            $nulls++;
            continue;
        }
        if (is_string($v) && preg_match('/^([a-z]+)_(\d+)$/', $v, $m)) {
            $strHits++;
            $node = new Node($row['kind'], $m[1] . '#' . ((int)$m[2] + $count));
            $out[$k] = ($prefix ?? 'p') . '/' . $node->label();
        } elseif (is_int($v)) {
            if ($v < 0) {
                throw new InvalidArgumentException("negative at $k");
            }
            $node = new Node($row['kind'], $v * 2 + 1);
            $out[$k] = $node->label();
        } elseif (is_bool($v)) {
            $out[$k] = $v ? 'yes' : 'no';
        } else {
            $out[$k] = 'other:' . gettype($v);
        }
        $count++;
    }
    return ['count' => $count, 'nulls' => $nulls, 'hits' => $strHits, 'out' => $out];
}

// Mixed loop that triggers Tier-11 Hybrid OSR on its very first call (loop >= 32 iterations)
function mixedHotLoop(int $n): array {
    $acc = 0;
    $tags = [];
    for ($i = 0; $i < $n; $i++) {
        $x = ($i % 5 === 0) ? null : (($i % 3 === 0) ? "k_$i" : $i);
        if ($x === null) {
            $acc += 10;
        } elseif (is_int($x)) {
            $acc += $x;
        } elseif (is_string($x) && $x !== 'k_0') {
            $tags[] = substr($x, 2);
        }
    }
    return [$acc, count($tags), $tags[0] ?? null, $tags[count($tags) - 1] ?? null];
}

$records = [
    'a' => ['kind' => 'item', 'val' => 'foo_10'],
    'b' => ['kind' => 'item', 'val' => null],
    'c' => ['kind' => 'num', 'val' => 7],
    'd' => ['kind' => 'flag', 'val' => true],
    'e' => ['kind' => 'flag', 'val' => false],
    'f' => ['kind' => 'arr', 'val' => [1, 2]],
    'skip' => 'not-array',
];

// Exceed HYBRID_JIT_THRESHOLD (32) to exercise both compilation and repeated native calls
$last = null;
for ($i = 0; $i < 45; $i++) {
    $last = classifyAndWalk($records, $i % 2 === 0 ? 'even' : null);
}
var_dump($last);

// Exception path inside Hybrid JIT compiled function
try {
    classifyAndWalk(['bad' => ['kind' => 'num', 'val' => -5]]);
} catch (InvalidArgumentException $e) {
    var_dump($e->getMessage(), $e->getTrace()[0]['function']);
}

// Single-call hot mixed OSR loop
var_dump(mixedHotLoop(120));
