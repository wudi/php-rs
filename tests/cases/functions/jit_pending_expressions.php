<?php
// Evaluate the argument after resolving the receiver, even if the argument
// changes the variable that supplied it or throws before the first send.
class PendingTarget {
    public function accept($value) { return static::class . ':' . $value; }
    public static function collect($value) { return static::class . '/' . $value; }
}
class PendingChild extends PendingTarget {}
class PendingMagic {
    public function __call($name, $args) { return $name . ':' . $args[0]; }
}

function pendingExpression($target, $argument) {
    return PendingChild::collect($target->accept($argument($target)));
}
function pendingTemporary($factory, $argument) {
    return $factory()->accept($argument());
}
function pendingClosure($values) {
    return array_map(static fn($v) => $v + 1, $values);
}

$replace = static function (&$target) {
    $target = new PendingChild;
    return 17;
};
$factory = static fn() => new PendingTarget;
$value = static fn() => 5;
for ($i = 0; $i < 160; ++$i) {
    $result = pendingExpression(new PendingTarget, $replace);
    $temporary = pendingTemporary($factory, $value);
    $mapped = pendingClosure([$i]);
}
var_dump($result, $temporary, $mapped);
foreach ([new PendingChild, new PendingMagic, new PendingTarget] as $target) {
    var_dump(pendingExpression($target, $replace));
}
try {
    pendingTemporary($factory, static fn() => throw new LogicException('argument'));
} catch (LogicException $e) {
    echo $e->getMessage(), "\n";
}
var_dump(pendingTemporary($factory, $value));

class PendingHook {
    public int $writes = 0;
    public int $value {
        set {
            ++$this->writes;
            if ($value < 0) throw new LogicException('write');
            $this->value = $value + 1;
        }
    }
    public function store($value) { return $this->value = $value; }
}
$hook = new PendingHook;
for ($i = 0; $i < 160; ++$i) $stored = $hook->store($i);
try {
    $hook->store(-1);
} catch (LogicException $e) {
    echo $e->getMessage(), "\n";
}
var_dump($stored, $hook->value, $hook->writes);
