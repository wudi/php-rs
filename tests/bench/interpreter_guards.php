<?php
// Small interpreter benchmarks for call/property/type/generator hot paths.
$mode = $argv[1] ?? 'all';
$loops = max(1, (int) ($argv[2] ?? 10000));
$warmup = min(1000, max(1, intdiv($loops, 20)));

function check(bool $ok, string $message): void
{
    if (!$ok) {
        fwrite(STDERR, "check failed: $message\n");
        exit(2);
    }
}

function bench(string $name, callable $body, int $loops, int $warmup): array
{
    for ($i = 0; $i < $warmup; $i++) {
        $body($i);
    }
    $start = hrtime(true);
    $checksum = 0;
    for ($i = 0; $i < $loops; $i++) {
        $checksum += $body($i);
    }
    $elapsed = hrtime(true) - $start;
    return [$name, $checksum, $elapsed, $loops];
}

function ordinary_pair(int $value, int $key): int { return $value + $key; }
function ordinary_extra(int $value): int { return $value + 7; }

function run_calls(int $loops, int $warmup): array
{
    $exact = static function (int $value, int $key): int { return $value + $key; };
    // Deliberately accept one argument: the second CV is an extra argument.
    $extra = static function (int $value): int { return $value + 7; };
    $key = 7;
    $rows = [];
    foreach ([
        ['closure_extra_cv', static fn(int $value) => $extra($value, $key)],
        ['closure_exact_args', static fn(int $i): int => $exact($i, 7)],
        ['ordinary_function', static fn(int $i): int => ordinary_pair($i, 7)],
        ['ordinary_extra_cv', static fn(int $i): int => ordinary_extra($i, 7)],
    ] as [$name, $body]) {
        $rows[] = bench($name, $body, $loops, $warmup);
    }
    check($rows[0][1] === $rows[1][1] && $rows[1][1] === $rows[2][1], 'call checksums');
    return $rows;
}

final class GuardRow
{
    public function __construct(public int $start) {}
}

final class GuardLoop
{
    public function __construct(public int $limit) {}
    public function run(array $rows): int
    {
        $sum = 0;
        foreach ($rows as $row) {
            if ($row->start >= $this->limit) {
                $sum += $row->start;
            } else {
                $sum += 1;
            }
        }
        return $sum;
    }
}

function run_properties(int $loops, int $warmup): array
{
    $rows = [];
    for ($i = 0; $i < 32; $i++) $rows[] = new GuardRow($i % 11);
    $obj = new GuardLoop(5);
    $result = bench('declared_property_foreach', static fn(int $i): int => $obj->run($rows), $loops, $warmup);
    check($result[1] === $loops * 140, 'property checksum');
    return [$result];
}

function typed_literal(int $value): int { return $value + 19; }
function direct_typed_literal(int $value): int { return $value; }
function typed_array_literal(int $value): array { return [$value]; }
function typed_float_literal(float $value): float { return $value; }
function run_literals(int $loops, int $warmup): array
{
    $closure = static fn(int $value): int => $value + 19;
    $rows = [];
    foreach ([
        ['typed_user_function', static fn(int $i): int => typed_literal($i)],
        ['raw_constant', static fn(int $i): int => $i + 19],
        ['typed_closure', static fn(int $i): int => $closure($i)],
        ['direct_typed_literal', static fn(int $i): int => direct_typed_literal($i)],
        ['typed_array_literal', static fn(int $i): int => typed_array_literal($i)[0]],
        ['int_to_float_coercion', static fn(int $i): int => (int) typed_float_literal($i)],
    ] as [$name, $body]) $rows[] = bench($name, $body, $loops, $warmup);
    check($rows[0][1] === $rows[1][1] && $rows[1][1] === $rows[2][1], 'literal checksums');
    check($rows[3][1] === $rows[4][1] && $rows[4][1] === $rows[5][1], 'typed literal checksums');
    return $rows;
}

function leaves(int $start, int $count): Generator
{
    for ($i = 0; $i < $count; $i++) {
        $v = $start + $i;
        yield $v;
        yield $v + 1;
        yield $v + 2;
        yield $v + 3;
    }
}
function layers(int $depth, int $start): Generator
{
    if ($depth === 0) { yield from leaves($start, 1); return; }
    yield from layers($depth - 1, $start + 1);
}
function batch_layers(int $depth, int $start, int $groups): Generator
{
    if ($depth === 0) {
        for ($group = 0; $group < $groups; $group++) {
            $base = $start + $group * 4;
            yield $base;
            yield $base + 1;
            yield $base + 2;
            yield $base + 3;
        }
        return;
    }
    yield from batch_layers($depth - 1, $start, $groups);
}
function run_generators(int $loops, int $warmup): array
{
    $depth = max(0, min(128, (int) ($GLOBALS['argv'][3] ?? 3)));
    $body = static function (int $i) use ($depth): int {
        $sum = 0;
        foreach (layers($depth, $i) as $value) $sum += $value;
        return $sum;
    };
    $result = bench('generator_yield_from', $body, $loops, $warmup);
    // Each loop yields four adjacent values.
    check($result[1] === 2 * $loops * ($loops - 1) + $loops * (4 * $depth + 6), 'generator checksum');
    return [$result];
}
function run_generator_batch(int $loops, int $warmup): array
{
    $depth = max(0, min(128, (int) ($GLOBALS['argv'][3] ?? 3)));
    $groups = max(1, min(1000, (int) ($GLOBALS['argv'][4] ?? 8)));
    $body = static function (int $i) use ($depth, $groups): int {
        $sum = 0;
        foreach (batch_layers($depth, $i, $groups) as $value) $sum += $value;
        return $sum;
    };
    $result = bench('generator_yield_batch', $body, $loops, $warmup);
    $per_loop = 2 * $groups * (4 * $groups - 1);
    check($result[1] === 4 * $groups * $loops * ($loops - 1) / 2 + $loops * $per_loop, 'generator batch checksum');
    return [$result];
}

$groups = $mode === 'all' ? ['calls', 'properties', 'literals', 'generators', 'generator_batch'] : [$mode];
$out = [];
foreach ($groups as $group) {
    $out = array_merge($out, match ($group) {
        'calls' => run_calls($loops, $warmup),
        'properties' => run_properties($loops, $warmup),
        'literals' => run_literals($loops, $warmup),
        'generators' => run_generators($loops, $warmup),
        'generator_batch' => run_generator_batch($loops, $warmup),
        default => throw new InvalidArgumentException("unknown mode: $group"),
    });
}
foreach ($out as [$name, $checksum, $elapsed, $iterations]) {
    echo json_encode(['check' => $name, 'checksum' => $checksum, 'loop_ns' => $elapsed, 'iterations' => $iterations]), "\n";
}
