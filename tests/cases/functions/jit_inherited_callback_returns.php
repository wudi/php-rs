<?php
declare(strict_types=1);

class Record {
    private string $key = 'base';
    public int $value = 0;

    public function key(): string { return $this->key; }
    public function read(): int { return $this->value; }

    public function change(int $a, int $b): int {
        $this->value = $a + $b;
        return $this->value;
    }
}
class SharedRecord extends Record {
    private string $key = 'child';
    public int $extra { get => 11; }
}
class ReplacedRecord extends Record {
    public int $value = 9;
}
class HookRecord extends Record {
    public int $value {
        get { echo 'get '; return $this->value + 1; }
        set { echo 'set '; $this->value = $value * 2; }
    }
}
function touchRecord(Record $record, int $n): array {
    return [$record->key(), $record->change($n, 1), $record->read()];
}

$shared = new SharedRecord;
for ($i = 0; $i < 160; ++$i) $last = touchRecord($shared, $i);
var_dump($last);
$hook = new HookRecord;
$hook->value = 3;
foreach ([$hook, new ReplacedRecord, new Record, $shared] as $row) {
    var_dump($row->read(), touchRecord($row, 20));
}
$alias =& $shared->value;
var_dump(touchRecord($shared, 6), $alias);

class Ticket {
    public static int $live = 0;
    public function __construct(public int $n) { ++self::$live; }
    public function __destruct() { --self::$live; }
}
function transform(int $base, array $items): array {
    static $calls = 0;
    ++$calls;
    return array_map(function ($v) use ($base): Ticket {
        if ($v < 0) throw new RangeException("negative $v");
        return new Ticket($base + $v);
    }, $items);
}
$n = 4;
for ($i = 0; $i < 180; ++$i) {
    $out = transform($i, [&$n, 2]);
}
var_dump($out[0]->n, $out[1]->n, Ticket::$live);
try {
    transform(1, [1, -2, 3]);
} catch (RangeException $e) {
    echo $e->getMessage(), "\n";
}
unset($out);
var_dump(Ticket::$live, $n);
