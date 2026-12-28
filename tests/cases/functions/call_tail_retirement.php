<?php
// A failed argument read must resume at that read, with earlier sends intact.
final class TailBatch {
    public int $calls = 0;
    public array $items = ['key' => 7];

    public function next() {
        return ++$this->calls;
    }

    public function invoke($fn, $local, $key, $marker) {
        return $fn(
            $this->next(), $marker, $this->calls, $this->items['key'],
            $local[$key], $marker, $this->items, $local
        );
    }
}

final class TailMarker {
    public function __construct(public string $name) {}
    public function __destruct() { echo "drop $this->name\n"; }
}

$batch = new TailBatch;
$collect = static function ($id, $first, $count, $field, $value, $last, $items, $local) {
    // Separate packed and mixed buffers while two arguments share an owner.
    $items['key']++;
    $local[] = $last;
    if ($value === 'throw') {
        throw new LogicException("callee $id");
    }
    if ($value === 'pause') {
        $value = Fiber::suspend([$id, $count, $field]);
    }
    return [$id, $count, $field, $items['key'], $value, $first === end($local), count($local)];
};
$shared = new TailMarker('shared');
for ($i = 0; $i < 200; ++$i) {
    $last = $batch->invoke($collect, [$i], 0, $shared);
}
var_dump($last);
set_error_handler(static function ($level, $message, $file, $line) use ($batch) {
    echo "$message at $line, call $batch->calls\n";
    throw new RuntimeException('argument');
});
try {
    foreach ([[], ['throw'], array_fill(0, 2049, 42)] as $local) {
        try {
            var_dump($batch->invoke($collect, $local, 0, new TailMarker('temporary')));
        } catch (Throwable $e) {
            echo $e->getMessage(), "\n";
        }
    }
} finally {
    restore_error_handler();
}
$fiber = new Fiber(static fn() => $batch->invoke($collect, ['pause'], 0, new TailMarker('fiber')));
var_dump($fiber->start());
$batch->items['key'] = 19;
var_dump($batch->invoke($collect, ['key' => 3], 'key', $shared));
$fiber->resume(8);
var_dump($fiber->getReturn(), $batch->calls, $batch->items);
unset($shared);

// Reuse the same frame with different lengths of undefined suffix.
function retireTail($n, $owner) {
    if ($n > 0) $a = [$owner];
    if ($n > 1) $b = $owner;
    if ($n > 2) $c = ['owner' => $owner];
    if ($n > 3) $d = $a;
    if ($n > 4) $e = $b;
    if ($n > 5) $f = $c;
    if ($n > 6) $g = $d;
    if ($n > 7) $h = $e;
    if ($n > 8) $i = $f;
    return count(get_defined_vars());
}
foreach ([9, 0, 4, 8, 3, 2, 7, 1, 6, 5] as $n) {
    var_dump(retireTail($n, new TailMarker("suffix-$n")));
}
