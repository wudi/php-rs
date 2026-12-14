<?php
class EntryBase {
    private const FLAG = 'base';
    public $values;
    function __construct($key, $value = 5) {
        $this->values = [self::FLAG, static::class, $key, $value, func_get_args()];
        if ($key === 'fail') throw new Exception('failed');
        if ($key === 'pause') $this->values[] = Fiber::suspend($value);
    }
    function __destruct() { echo 'drop ', $this->values[2], "\n"; }
}
class EntryChild extends EntryBase {}
class EntryAlias {
    function __construct(&$n) { ++$n; }
}
class EntryTyped {
    function __construct(public int $n, public string $label = 'ok') {}
}
class EntryEmpty {}
class EntryHidden {
    private function __construct(public $v) {}
    static function make($v) { return new EntryHidden($v); }
}
function entryValue($n) {
    echo 'evaluate ', $n, "\n";
    return $n;
}
function enter($i) {
    $a = new EntryChild('first', $i);
    $b = new EntryBase('default');
    var_dump($a->values, $b->values);
    var_dump((new EntryChild('extra', $i, 42))->values);
    var_dump((new EntryChild(value: $i, key: 'named'))->values);
    var_dump((new EntryChild(...['unpacked', $i]))->values);
    var_dump((new EntryChild('nested', entryValue($i)))->values);
    try {
        new EntryChild('fail', $i);
    } catch (Exception $e) { echo $e->getMessage(), "\n"; }
    new EntryAlias($i);
    var_dump($i, (new EntryTyped($i))->n);
    try {
        new EntryTyped([]);
    } catch (TypeError $e) { echo get_class($e), "\n"; }
    new EntryEmpty(entryValue($i));
    var_dump(EntryHidden::make($i)->v);
    try {
        new EntryHidden($i);
    } catch (Error $e) { echo $e->getMessage(), "\n"; }
    unset($a, $b);
}
foreach ([1, 5, 11] as $i) enter($i);
$fiber = new Fiber(fn() => new EntryChild('pause', 7));
var_dump($fiber->start());
$fiber->resume(29);
var_dump($fiber->getReturn()->values);
unset($fiber);
