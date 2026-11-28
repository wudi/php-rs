<?php
// Track 3B Hybrid JIT & interned single-byte string offset coverage.

$s = "abcXYZ";
$c = $s[0];
debug_zval_dump($c);

class HybridCursor {
    public array $items;
    public int $pos = 0;
    public int $acc = 0;
    public string $cur = "";
    public string $buf = "HelloWorld0123456789";

    public function __construct(array $items) {
        $this->items = $items;
    }

    public function step(): int {
        $sum = 0;
        $n = count($this->items);
        $blen = strlen($this->buf);
        for ($i = 0; $i < 200; $i++) {
            $this->pos = $i % $n;
            $s = $this->items[$this->pos];
            $this->cur = $s;
            $ch = $this->buf[$i % $blen];
            $this->acc += ord($ch) + strlen($this->cur);
            $this->pos++;
            $sum += $this->acc + $this->pos;
            $this->cur = "const_str";
            $this->acc -= 1;
            --$this->pos;
        }
        return $sum + count($this->items);
    }
}

class HybridMagicSet {
    public string $val = "init";
    public array $log = [];
    public function __set(string $k, mixed $v): void {
        $this->log[] = "$k=$v";
    }
    public function run(): void {
        for ($i = 0; $i < 80; $i++) {
            $this->val = "s$i";
            if ($i === 50) {
                unset($this->val);
            }
        }
    }
}

class HybridOverflow {
    public int|float $n = PHP_INT_MAX - 2;
    public function bump(): void {
        for ($i = 0; $i < 60; $i++) {
            $this->n++;
        }
    }
    public function addBig(): void {
        $this->n = PHP_INT_MAX - 10;
        for ($i = 0; $i < 60; $i++) {
            $this->n += 5;
        }
    }
}

class HybridTypedErr {
    public int $x = 1;
    public function badAssign(): void {
        for ($i = 0; $i < 60; $i++) {
            $this->x = ($i === 55) ? "oops" : $i;
        }
    }
}

$cur = new HybridCursor(["alpha", "beta", "gamma", "delta"]);
echo "cursor=" . $cur->step() . " acc=" . $cur->acc . " cur=" . $cur->cur . "\n";

$m = new HybridMagicSet();
$m->run();
echo "magic_count=" . count($m->log) . " first=" . ($m->log[0] ?? '') . " last=" . end($m->log) . "\n";

$ov = new HybridOverflow();
$ov->bump();
var_dump($ov->n);
$ov->addBig();
var_dump($ov->n);

try {
    (new HybridTypedErr())->badAssign();
} catch (TypeError $e) {
    echo "caught=" . get_class($e) . "\n";
}

function hybridStrEdges(string $s): string {
    $out = "";
    for ($i = 0; $i < 60; $i++) {
        $idx = ($i < 55) ? ($i % strlen($s)) : -1;
        $out .= $s[$idx];
    }
    return $out;
}
echo "edges=" . hybridStrEdges("abcd") . "\n";
