<?php
class BaseDispatch {
    private function f($n) { return 'parent'; }
    private function value() { return 10; }
    private static function tag() { return 'base'; }

    public function g($n) { return $this->f($n).'!'; }
    public function sum($peer) { return $this->VaLuE() + $peer->value(); }
    public function nested($n) { return $this->wrap($this->f($n)); }
    private function wrap($s) { return "[$s]"; }
    public static function tags() { return self::tag().'/'.static::tag(); }
}
class VisibleDispatch extends BaseDispatch {
    public function f($n) { return 'child'; }
    public function value() { return 20; }
    public static function tag() { return 'visible'; }
}
class GrandDispatch extends VisibleDispatch {
    public static function tag() { return 'grand'; }
}
class IntermediateDispatch extends BaseDispatch {}
class LateDispatch extends IntermediateDispatch {
    public function f($n) { return 'late'; }
    public function value() { return 60; }
}
class ProtectedDispatch extends BaseDispatch {
    protected function f($n) { return 'protected'; }
    protected function value() { return 40; }
    protected static function tag() { return 'protected'; }
}
class PrivateDispatch extends BaseDispatch {
    private function f($n) { return 'private'; }
    private function value() { return 50; }
    public function local($n) { return $this->f($n).$this->value(); }
}
trait HiddenDispatch {
    private function f($n) { return 'trait'.$n; }
    private static function tag() { return 'trait'; }
    public function invoke($n) { return $this->F($n).self::tag().static::tag(); }
}
class TraitOwner { use HiddenDispatch; }
class TraitChild extends TraitOwner {
    public function f($n) { return 'shadow'; }
    public static function tag() { return 'child'; }
}

$c = new VisibleDispatch;
for ($i = 0; $i < 16; ++$i) echo $c->g($i), "\n";
$private = new PrivateDispatch;
$all = [$c, new GrandDispatch, new LateDispatch, new ProtectedDispatch, $private, new BaseDispatch];
$trait = new TraitChild;
for ($i = 0; $i < 80; ++$i) {
    $item = $all[$i % count($all)];
    echo $item->g($i), $item->sum($c), $item->nested($i), $item::tags(), ' ',
         $private->local($i), ' ', $trait->invoke($i), ' ', $c->f($i), "\n";
}
