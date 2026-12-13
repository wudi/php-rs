<?php
// Run the same timed section twice only when the runner requests a warm loop.
// All result validation and output stay outside the measured interval.
function finishFrameworkPass(float $ms, mixed $check): bool {
    static $first;
    if ($first === null && getenv('PHPRS_BENCH_WARM') === '1') {
        $first = [$ms, $check];
        return true;
    }
    $result = ['ms' => $ms, 'check' => $check];
    if ($first !== null) {
        if ($check !== $first[1]) {
            throw new RuntimeException('warmup result changed');
        }
        $result['passes_ms'] = [$first[0], $ms];
    }
    echo json_encode($result, JSON_THROW_ON_ERROR);
    return false;
}
