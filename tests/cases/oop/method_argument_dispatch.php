<?php
trait DispatchScope {
    public static function pair($a, $b = 'default') {
        return [self::class, static::class, get_called_class(), $a, $b];
    }
}
class DispatchBase {
    use DispatchScope;
    private const TOKEN = 'base';
    public static function forwarded($v) {
        return [self::TOKEN, self::pair($v), static::pair($v)];
    }
    public static function eight($a, $b, $c, $d, $e, $f, $g, $h, $i = 0) {
        return [func_num_args(), static::class, $a + $b + $c + $d + $e + $f + $g + $h + $i];
    }
    public static function change(&$v) { $v += 10; }
    public static function __callStatic($name, $args) { return [$name, $args]; }
}
class DispatchChild extends DispatchBase {
    public static function viaParent($v) { return parent::pair($v); }
}
class DispatchLeaf extends DispatchChild {}
class DispatchTemp {
    function __construct(public $id) {}
    function join($a, $b) { return [$this->id, $a, $b]; }
    function __destruct() { echo "drop $this->id\n"; }
}
function dispatchValue($id) {
    echo "value $id\n";
    if ($id < 0) throw new Exception('stop');
    return $id;
}
function dispatchTemp($id) { return new DispatchTemp($id); }
function callMethods($i) {
    $v = $i;
    DispatchChild::change($v);
    $args = [$v, $i];
    var_dump(DispatchChild::pair($v), DispatchLeaf::forwarded($i), DispatchLeaf::viaParent($i));
    var_dump(DispatchChild::pair(b: $i, a: $v), DispatchChild::pair(...$args));
    var_dump(DispatchLeaf::eight($i, 2, 3, 4, 5, 6, 7, 8));
    var_dump(DispatchLeaf::eight($i, 2, 3, 4, 5, 6, 7, 8, 9));
    var_dump(DispatchChild::pair(dispatchValue($i), dispatchValue($v)));
    var_dump(DispatchLeaf::missing($i, named: $v));
    $callable = DispatchLeaf::pair(...);
    var_dump($callable($i));
    var_dump(dispatchTemp($i)->join($v, $i));
    var_dump(dispatchTemp($i)->join(dispatchValue($v), $i));
    try {
        dispatchTemp($i)->join(dispatchValue(-1), dispatchValue(99));
    } catch (Exception $e) {
        echo $e->getMessage(), "\n";
    }
}
foreach ([1, 3, 5] as $i) callMethods($i);
