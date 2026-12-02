<?php
class MethodBase {
    public function value() { return static::class; }
    private function scoped() { return 'base private'; }
    protected function hidden() { return 'base protected'; }
    public function inside() { return [$this->scoped(), $this->hidden()]; }
    public static function staticValue() { return static::class; }
}
class MethodInherited extends MethodBase {}
class MethodOverride extends MethodBase {
    public function other() { return 'other'; }
    public function value() { return 'override'; }
    public function scoped() { return 'child public'; }
    public function __call($name, $args) { return [$name, $args]; }
}
class MethodMagic {
    public function __call($name, $args) { return [$name, $args]; }
}

function literalCall($receiver) { return $receiver->VaLuE(); }
function dynamicCall($receiver, $name) { return $receiver->$name(); }
function firstClass($receiver) { return $receiver->value(...); }
function outside($receiver) { return $receiver->scoped(); }
function protectedOutside($receiver) { return $receiver->hidden('argument'); }
function staticViaObject($receiver) { return $receiver->staticValue(); }

$a = new MethodInherited;
$b = new MethodOverride;
$magic = new MethodMagic;
foreach ([$a, $a, $b, $a, $b, $b, $magic, $a, null, $a] as $receiver) {
    try {
        var_dump(literalCall($receiver));
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
}
var_dump(dynamicCall($b, 'VaLuE'), dynamicCall($b, 'SCOPED'));
for ($i = 0; $i < 2; $i++) {
    var_dump($b->inside(), outside($b), protectedOutside($b), staticViaObject($a));
}
$call = static function ($receiver) { return $receiver->scoped(); };
$childScope = $call->bindTo(null, MethodOverride::class);
$parentScope = $call->bindTo(null, MethodBase::class);
var_dump($childScope($b), $parentScope($b), $childScope($b));
foreach ([$a, $a, $b, $magic, $b] as $receiver) {
    $callable = firstClass($receiver);
    var_dump($callable());
}
foreach (['outside', 'protectedOutside'] as $attempt) {
    try {
        $attempt($a);
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
}
