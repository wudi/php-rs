<?php
// A `&__get` reference is the write target for a dimension write, and only
// __isset (no __get) makes empty() report an empty value.

class Bag {
    private $s = ['list' => [1]];
    public function &__get($n) { return $this->s[$n]; }
    public function __set($n, $v) { $this->s[$n] = $v; }
}
$b = new Bag;
$b->list[1] = 2;
$b->list[] = 3;
var_dump($b->list);

class Guard {
    private $data = [];
    public function __construct($d) { $this->data = $d; }
    public function __isset($n) { return isset($this->data[$n]); }
}
$g = new Guard(['k' => '']);
var_dump(isset($g->k), empty($g->k));
$g2 = new Guard(['k' => 'v']);
var_dump(isset($g2->k), empty($g2->k));
$g3 = new Guard([]);
var_dump(isset($g3->k), empty($g3->k));
