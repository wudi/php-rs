<?php
class Window {
    public $start = 2, $stop = 4;
    function contains($b) {
        if ($b->start >= $this->stop) return 'after';
        if ($this->start > $b->stop) return 'before';
        if ($b->start == $this->start) return 'same';
        return 'inside';
    }
    function emptyRange() {
        if ($this->start != $this->stop) return false;
        return true;
    }
}
class Coordinate {
    public $x, $y, $z, $t, $u, $v, $w, $start = 3, $stop = 4;
}
class MagicPoint {
    public function __get($name) {
        echo "read $name\n";
        return 2;
    }
}
class MovedPoint {
    public $start { get { echo "start\n"; return 3; } }
    public $stop { get { echo "stop\n"; throw new Exception('stop'); } }
}
function earlier($a, $b) {
    if ($a->start < $b->stop) return 1;
    if ($a->stop <= $b->start) return 2;
    return 3;
}
$w = new Window;
$p = new Coordinate;
for ($i = 0; $i < 400; ++$i) {
    $p->start = $i % 6;
    $p->stop = $i % 4;
    $w->contains($p);
    $w->emptyRange();
    earlier($p, $w);
}
foreach ([[PHP_INT_MAX, PHP_INT_MIN], [PHP_INT_MIN, PHP_INT_MAX], [2, 2], [3, 3],
          [2, 1], [4, 4], [1, 3], [3.5, 2.5], [null, true], ['3', '2'], [NAN, -1]] as [$x, $y]) {
    $p->start = $x;
    $p->stop = $y;
    var_dump($w->contains($p), earlier($p, $w), earlier($w, $p), earlier($p, $p));
}
$w->stop = 2;
var_dump($w->emptyRange(), $w->contains($w));
$p->start =& $w->start;
$p->stop =& $w->stop;
var_dump($w->contains($p), earlier($p, $w));
$w->start = 1;
var_dump($w->contains($p), $w->emptyRange(), earlier($p, $w));
foreach ([new MagicPoint, new MovedPoint] as $other) {
    try {
        var_dump(earlier($other, $other), $w->contains($other));
    } catch (Throwable $e) { echo $e->getMessage(), "\n"; }
}
set_error_handler(static function ($code, $message) { echo "$message\n"; });
$other = new Coordinate;
unset($other->start);
var_dump($w->contains($other), earlier($other, $w));
restore_error_handler();

class WiderWindow extends Window {
    public $a, $b, $c, $d, $e, $f, $g;
}
class ObservedWindow extends Window {
    public $stop = 4 {
        get { echo "get stop\n"; return $this->stop + 2; }
    }
}
$p = new Coordinate;
$p->start = 5;
foreach ([new WiderWindow, new ObservedWindow] as $window) {
    var_dump($window->contains($p), $window->emptyRange());
}
