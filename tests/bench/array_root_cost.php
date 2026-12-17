<?php
/** VM2b probe: array root metadata and the cost of writes after root scans. */

[$script, $suite, $case, $size, $rounds] = array_pad($argv, 5, null);
$size = (int) $size;
$rounds = (int) $rounds;

function make_array(int $size): array {
    $a = [];
    for ($i = 0; $i < $size; ++$i) {
        $a[$i] = $i + 1;
    }
    return $a;
}

function prepare(string $case, int $size): array {
    $a = make_array($size);
    if ($case === 'scanned-no-refs') {
        $sink = 0;
        foreach ($a as $value) {
            $sink += $value;
        }
    } elseif ($case === 'ref-insert-delete') {
        $ref =& $a[0];
        $ref += 1;
        unset($ref);
    }
    return $a;
}

if ($suite === 'memory') {
    $before_raw = memory_get_usage(false);
    $before_alloc = memory_get_usage(true);
    $arrays = [];
    for ($i = 0; $i < $rounds; ++$i) {
        $arrays[] = prepare($case, $size);
    }
    $after_raw = memory_get_usage(false);
    $after_alloc = memory_get_usage(true);
    $checksum = 0;
    foreach ($arrays as $a) {
        $checksum = ($checksum + $a[0] + $a[$size - 1]) & 0x7fffffff;
        if ($case === 'scanned-no-refs') {
            foreach ($a as $value) {
                $checksum = ($checksum + $value) & 0x7fffffff;
            }
        }
    }
    $raw_bytes = $after_raw - $before_raw;
    $alloc_bytes = $after_alloc - $before_alloc;
    echo json_encode([
        'rounds' => $rounds,
        'bytes' => $raw_bytes,
        'bytes_per_array' => $raw_bytes / $rounds,
        'allocator_bytes' => $alloc_bytes,
        'allocator_bytes_per_array' => $alloc_bytes / $rounds,
        'checksum' => $checksum,
        'state' => [$size, $rounds, $case],
        'unit' => 'memory_get_usage(false) logical bytes/array (not RSS)',
    ], JSON_THROW_ON_ERROR), "\n";
    exit;
}

$a = prepare($case, $size);
$checksum = 0;
$start = hrtime(true);
for ($i = 0; $i < $rounds; ++$i) {
    if ($case === 'ref-insert-delete') {
        // Use fresh keys so the original array elements and their order survive.
        $key = $size + $i;
        $ref =& $a[$key];
        $ref = $i + 1;
        $checksum = ($checksum + $ref) & 0x7fffffff;
        unset($ref);
        unset($a[$key]);
    } else {
        $slot = $i % $size;
        $a[$slot] = $a[$slot] + 1;
        $checksum = ($checksum + $a[$slot]) & 0x7fffffff;
    }
}
$elapsed = hrtime(true) - $start;
echo json_encode([
    'rounds' => $rounds,
    'ns' => $elapsed,
    'ns_per_pair' => $case === 'ref-insert-delete' ? $elapsed / $rounds : null,
    'checksum' => $checksum,
    'state' => [$size, $rounds, $case, $a[0], $a[$size - 1]],
], JSON_THROW_ON_ERROR), "\n";
