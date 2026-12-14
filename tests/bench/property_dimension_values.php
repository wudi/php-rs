<?php
// iters: 500000
class StackValues {
    protected array $rows = [0, 0, 0, 0];
    protected int $position = 0;
    public function run($n) {
        $start = hrtime(true);
        for ($i = 0; $i < $n; ++$i) {
            $index = $i & 3;
            $this->position = $i;
            $this->rows[$index] = $this->position;
        }
        $elapsed = hrtime(true) - $start;
        if ($this->rows !== range($n - 4, $n - 1)) throw new LogicException('Invalid rows');
        return $elapsed / $n;
    }
}
echo (new StackValues)->run(500000), "\n";
