<?php

function cursor_probe(string $case, int $size, int $rounds): array
{
    [$kind, $shape, $hole] = array_pad(explode('-', $case, 3), 3, '');
    $array = [];
    for ($i = 0; $i < $size; ++$i) {
        $array[$kind === 'string' ? 'key' . $i : $i] = $i + 1;
    }
    if ($shape === 'sparse') {
        unset($array[$kind === 'string' ? 'key' . (int) $hole : (int) $hole]);
    }
    $sum = 0;
    $start = hrtime(true);
    for ($round = 0; $round < $rounds; ++$round) {
        foreach (new ArrayIterator($array) as $value) {
            $sum += $value;
        }
    }
    $ns = hrtime(true) - $start;
    $expected = $rounds * intdiv($size * ($size + 1), 2);
    if ($shape === 'sparse') {
        $expected -= $rounds * ((int) $hole + 1);
    }
    if ($sum !== $expected) {
        throw new LogicException("cursor checksum mismatch");
    }
    return ['ns' => $ns, 'checksum' => $sum,
        'state' => array_slice($array, 0, 5, true)];
}

function first_value(array $array): int
{
    foreach ($array as $value) return $value;
    throw new LogicException("empty array");
}

function steady_probe(string $case, int $size, int $rounds): array
{
    $array = range(1, $size);
    // Keep the initial full negative scan out of steady-state measurements.
    // The roots/same-array control includes that first scan.
    if (first_value($array) !== 1) throw new LogicException("warmup mismatch");
    $sum = 0;
    $start = hrtime(true);
    if ($case === 'return') {
        for ($i = 0; $i < $rounds; ++$i) $sum += first_value($array);
    } else {
        for ($i = 0; $i < $rounds; ++$i) {
            foreach ($array as $value) {
                $sum += $value;
                break;
            }
        }
    }
    $ns = hrtime(true) - $start;
    if ($sum !== $rounds) throw new LogicException("steady exit mismatch");
    return ['ns' => $ns, 'checksum' => $sum, 'state' => array_slice($array, 0, 3)];
}

function overwrite_probe(string $case, int $size, int $rounds): array
{
    $array = range(1, $size);
    $key = $size - 1;
    if ($case === 'hole') {
        unset($array[1]);
    } elseif ($case === 'hash-int' || $case === 'hash-string') {
        $array['tail'] = 0;
        if ($case === 'hash-string') $key = 'tail';
    } elseif ($case === 'alias') {
        $alias =& $array[$key];
    }
    if (first_value($array) !== 1) throw new LogicException("warmup mismatch");
    $sum = 0;
    $start = hrtime(true);
    for ($round = 0; $round < $rounds; ++$round) {
        $array[$key] = $round;
        foreach ($array as $value) {
            $sum += $value;
            break;
        }
    }
    $ns = hrtime(true) - $start;
    if ($sum !== $rounds || $array[$key] !== $rounds - 1
        || ($case === 'alias' && $alias !== $rounds - 1)) {
        throw new LogicException("overwrite checksum mismatch");
    }
    return ['ns' => $ns, 'checksum' => $sum,
        'state' => [count($array), $array[$key], $alias ?? null]];
}

function roots_probe(string $case, int $size, int $rounds): array
{
    $array = range(1, $size);
    $reference = null;
    if ($case === 'direct-ref' || $case === 'write-after-ref') {
        $reference =& $array[0];
    }
    if ($case === 'write-after-ref') {
        $reference = 2;
    }
    $sum = 0;
    $start = hrtime(true);
    for ($round = 0; $round < $rounds; ++$round) {
        if ($case === 'direct-write') {
            $array[0] = 1 + ($round & 1);
        }
        if ($case === 'cold-build') {
            $fresh = range(1, $size);
            foreach ($fresh as $value) {
                $sum += $value;
                break;
            }
        } else {
            foreach ($array as $value) {
                $sum += $value;
                break;
            }
        }
    }
    $ns = hrtime(true) - $start;
    $expected = $rounds;
    if ($case === 'write-after-ref') {
        $expected *= 2;
    } elseif ($case === 'direct-write') {
        $expected = intdiv($rounds + 1, 2) + 2 * intdiv($rounds, 2);
    }
    if ($sum !== $expected) {
        throw new LogicException("root checksum mismatch");
    }
    unset($reference);
    return ['ns' => $ns, 'checksum' => $sum,
        'state' => array_slice($array, 0, 3)];
}

$suite = $argv[1] ?? 'cursor';
$case = $argv[2] ?? 'cursor';
$size = max(1, (int) ($argv[3] ?? 256));
$rounds = max(1, (int) ($argv[4] ?? 1));
if ($suite === 'cursor') {
    $result = cursor_probe($case, $size, $rounds);
} elseif ($suite === 'roots') {
    $result = roots_probe($case, $size, $rounds);
} elseif ($suite === 'steady') {
    $result = steady_probe($case, $size, $rounds);
} elseif ($suite === 'overwrite') {
    $result = overwrite_probe($case, $size, $rounds);
} elseif ($suite === 'framework') {
    require __DIR__ . '/array_iteration_frameworks.php';
    $result = framework_probe($case, $size, $rounds);
} else {
    throw new InvalidArgumentException("unknown suite: $suite");
}
echo json_encode($result, JSON_THROW_ON_ERROR), "\n";
