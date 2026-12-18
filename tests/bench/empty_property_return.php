<?php
// Keep the method and call site identical across array and Countable inputs.
final class PendingWork {
    public int $processed = 0;
    public array|Countable $items = [];

    private function flush(): void {
        if (count($this->items) === 0) {
            return;
        }
        $this->processed++;
    }

    public function run(array $inputs, int $n): int {
        $this->processed = 0;
        for ($i = 0; $i < $n; ++$i) {
            $this->items = $inputs[$i & 1];
            $this->flush();
        }
        return $this->processed;
    }
}

final class ObservedCount implements Countable {
    public int $calls = 0;

    public function count(): int {
        $this->calls++;
        return 0;
    }
}

$queue = new PendingWork;
$observed = new ObservedCount;
$inputs = match ($argv[1] ?? 'empty') {
    'empty' => [[], []],
    'nonempty' => [[1], [2]],
    'mixed' => [[], [1]],
    'countable' => [$observed, $observed],
};
$n = max(1, (int)($argv[2] ?? 200000));
require __DIR__ . '/framework_pass.php';
do {
    $observed->calls = 0;
    $start = hrtime(true);
    $done = $queue->run($inputs, $n);
    $ms = (hrtime(true) - $start) / 1e6;
} while (finishFrameworkPass($ms, [$done, $observed->calls]));
