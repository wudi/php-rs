<?php
class Point {
    public int $x;
    public int $y;
    public function __construct(int $x, int $y) {
        $this->x = $x;
        $this->y = $y;
    }
    public function sum(): int {
        return $this->x + $this->y;
    }
}
$p = new Point(3, 4);
echo $p->sum(), "\n";
echo $p->x, ",", $p->y, "\n";

class Point3 extends Point {
    public int $z;
    public function __construct(int $x, int $y, int $z) {
        parent::__construct($x, $y);
        $this->z = $z;
    }
    public function sum(): int {
        return parent::sum() + $this->z;
    }
}
$p3 = new Point3(1, 2, 3);
echo $p3->sum(), "\n";
