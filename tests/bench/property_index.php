<?php
final class Table {
    public int $pad = 0;
    public function __construct(public array $rows) {}
    public function rows(): array { return $this->rows; }
    public function getter(int $iterations): int {
        $sum = 0;
        for ($i = 0; $i < $iterations; ++$i) {
            $k = $i & 3;
            $sum += $this->rows()[$k];
        }
        return $sum;
    }
    public function run(int $iterations): int {
        $sum = 0;
        for ($i = 0; $i < $iterations; ++$i) {
            $k = $i & 3;
            $sum += $this->rows[$k];
        }
        return $sum;
    }
}
$method = match ($argv[1] ?? 'direct') {
    'direct' => 'run', 'getter' => 'getter',
};
$table = new Table([3, 7, 15, 31]);
for ($i = 0; $i < 160; ++$i) $table->$method(20);
$start = hrtime(true);
$sum = $table->$method(1000000);
$ms = (hrtime(true) - $start) / 1e6;
if ($sum !== 14000000) throw new Exception("unexpected sum");
echo json_encode(['ms' => $ms, 'check' => $sum]), "\n";
