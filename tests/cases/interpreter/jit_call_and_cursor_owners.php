<?php
declare(strict_types=1);

class Payload {
    public static int $released = 0;
    public function __construct(public int $id) {}
    public function __destruct() { ++self::$released; }
}
class Reader {
    public function value(Payload $item, int $delta, string $suffix): string {
        return ($item->id + $delta) . $suffix;
    }
}
class OtherReader extends Reader {
    public function value(Payload $item, int $delta, string $suffix): string {
        $twice = 2 * $delta;
        $result = $item->id + $twice;
        return $suffix . $result;
    }
}
class ThrowReader extends Reader {
    public function value(Payload $item, int $delta, string $suffix): string {
        throw new LogicException($suffix . $item->id);
    }
}
class Walk {
    public string $suffix = '!';
    public function pass($reader, $item, $delta) {
        return $reader->value($item, $delta, $this->suffix);
    }
    public function run($reader, $rows) {
        $out = '';
        foreach ($rows as $key => $item) {
            $out .= $key . $this->pass($reader, $item, 1);
        }
        return $out;
    }
}
function referenceDestinations($rows, &$k, &$v) {
    foreach ($rows as $k => $v) {}
}

$walk = new Walk;
$a = new Reader;
$b = new OtherReader;
$rows = [new Payload(1), new Payload(2), new Payload(3)];
unset($rows[1]);
$shared = $rows;
$rows['last'] = &$rows[0];
$cursor = new ArrayIterator($rows);
$sum = 0;
for ($i = 0; $i < 100; ++$i) {
    $source = $i % 2 ? $rows : $cursor;
    $sum += strlen($walk->run($i < 50 ? $a : $b, $source));
}
var_dump($sum, $walk->run($a, $shared), $walk->run($b, $cursor));
referenceDestinations($rows, $k, $v);
var_dump($k, $v->id, $v === $rows[0]);
try {
    $walk->run(new ThrowReader, $cursor);
} catch (LogicException $e) {
    echo $e->getMessage(), "\n";
}
try {
    $walk->pass($a, $v, '2');
} catch (TypeError $e) {
    echo "strict\n";
}
$weak = WeakReference::create($v);
unset($rows, $shared, $v, $cursor, $source, $e);
gc_collect_cycles();
var_dump(Payload::$released, $weak->get());
