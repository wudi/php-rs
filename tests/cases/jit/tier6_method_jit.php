<?php
// Phase 16: Standalone Object Method JIT (`$this->prop`, typed object params,
// and OSR loops accessing `$this->prop`), including deopt & guard edge cases.

class Point {
    public int|float $x;
    public int|float $y;
    private int $steps = 0;

    public function __construct(int $x, int $y) {
        $this->x = $x;
        $this->y = $y;
    }

    public function move(int $dx, int $dy): int {
        $this->x += $dx;
        $this->y += $dy;
        $this->steps++;
        return $this->steps;
    }

    public function normSq(): int {
        return $this->x * $this->x + $this->y * $this->y;
    }

    public function distSq(self $other): int {
        $dx = $this->x - $other->x;
        $dy = $this->y - $other->y;
        return $dx * $dx + $dy * $dy;
    }

    public function accumulateLoop(int $n): int {
        // Prologue side effect keeps outer frame non-leaf, while inner loop OSR-compiles `$this->steps`.
        $tag = strtoupper("ok");
        $sum = 0;
        for ($i = 1; $i <= $n; $i++) {
            $this->steps += 1;
            $sum += $this->x + $i;
        }
        return $tag === "OK" ? $sum : -1;
    }

    public function getSteps(): int {
        return $this->steps;
    }
}

class Point3D extends Point {
    public int $z;
    public function __construct(int $x, int $y, int $z) {
        parent::__construct($x, $y);
        $this->z = $z;
    }
}

function dot(Point $a, Point $b): int {
    return $a->x * $b->x + $a->y * $b->y;
}

class HookedBox {
    public int $reads = 0;
    public int $v = 10 {
        get {
            $this->reads++;
            return $this->v * 2;
        }
        set (int $val) {
            $this->v = $val + 1;
        }
    }

    public function bump(int $d): int {
        $this->v = $this->v + $d;
        return $this->v;
    }
}

// 1. Standalone method JIT (called from a non-JIT loop because of dummy array push / dynamic dispatch)
$p1 = new Point(1, 2);
$p2 = new Point(4, 6);
$log = [];
for ($i = 0; $i < 40; $i++) {
    $s = $p1->move(1, 2);
    $d = $p1->distSq($p2);
    $dp = dot($p1, $p2);
    if ($i === 0 || $i === 25 || $i === 39) {
        $log[] = "$i:$s:$d:$dp";
    }
}
echo "move_dist_dot=", implode(",", $log), "\n";
echo "p1_xy_steps=", $p1->x, ",", $p1->y, ",", $p1->getSteps(), "\n";

// 2. Mid-method int overflow deopt: `$this->x += $dx` must NOT re-execute when `$this->y += $dy` overflows!
$ov = new Point(10, PHP_INT_MAX - 2);
for ($i = 0; $i < 20; $i++) {
    $ov->move(1, 0);
}
$before_x = $ov->x;
$ov->move(5, 10); // overflows $ov->y to float, while $ov->x must advance by exactly 5!
var_dump($before_x, $ov->x, $ov->y, is_float($ov->y), $ov->getSteps());

// 3. Polymorphic subclass ClassId guard on inherited method
$p3 = new Point3D(3, 4, 5);
$ns_sum = 0;
for ($i = 0; $i < 30; $i++) {
    $ns_sum += $p2->normSq();
}
echo "p2_norm_sum=$ns_sum p3_norm=", $p3->normSq(), "\n";

// 4. OSR loop inside an instance method accessing `$this->prop`
$lp = new Point(5, 0);
$acc = $lp->accumulateLoop(200);
echo "loop_acc=$acc loop_steps=", $lp->getSteps(), "\n";

// 5. PHP 8.4 property hooks must never be bypassed
$hb = new HookedBox();
$hres = 0;
for ($i = 0; $i < 25; $i++) {
    $hres = $hb->bump(1);
}
echo "hooked_res=$hres reads=", $hb->reads, "\n";
