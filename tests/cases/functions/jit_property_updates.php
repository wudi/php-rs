<?php
class UpdateTarget {
    public int $value = 1;
}

class UpdateWide {
    public $a, $b, $c, $d, $e, $f, $g, $h;
    public $value = 1;
}

class UpdateHook {
    private int $stored = 3;
    public int $value {
        get { echo "get\n"; return $this->stored; }
        set { echo "set $value\n"; $this->stored = $value; }
    }
}

class UpdateOnce {
    public function __construct(public readonly int $value = 2) {}
}

function updateValue($obj, $step) {
    $sum = ($obj->value += $step + 1);
    $obj->value -= $step;
    $product = ($obj->value *= $step);
    $obj->value &= 255;
    $obj->value |= 2;
    $obj->value ^= 5;
    return [$sum, $product, $obj->value];
}

function multiplyValue($obj, $step) {
    return $obj->value *= $step + 1;
}

function defaultClass($obj, $name = null) {
    $name ??= $obj::class;
    return $name;
}

function defaultValue($fallback) {
    $local = null;
    $local ??= $fallback;
    return $local;
}

$target = new UpdateTarget;
$wide = new UpdateWide;
for ($i = 0; $i < 200; ++$i) {
    $last = updateValue($target, 3);
    $wide->value = 4;
    $product = multiplyValue($wide, 2);
    defaultClass($target);
    defaultValue('default');
}
var_dump($last, $product);
$alias =& $target->value;
var_dump(updateValue($target, 2), $alias);
unset($alias);
foreach ([new UpdateWide, new UpdateHook, new UpdateOnce, new UpdateTarget] as $other) {
    if ($other instanceof UpdateTarget) {
        unset($other->value);
    }
    try {
        var_dump(updateValue($other, 3));
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
}
$typed = new UpdateTarget;
$typed->value = PHP_INT_MAX;
try {
    updateValue($typed, 1);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump($typed->value);
$target->value = $wide->value = PHP_INT_MAX;
foreach ([$target, $wide] as $obj) {
    try {
        var_dump(multiplyValue($obj, 1));
    } catch (TypeError $e) {
        echo $e->getMessage(), "\n";
    }
    var_dump($obj->value);
}
foreach ([$target, $wide, null, 3, 'text'] as $obj) {
    try {
        var_dump(defaultClass($obj));
    } catch (TypeError $e) {
        echo $e->getMessage(), "\n";
    }
}
var_dump(defaultClass(null, 'given'));
foreach (['string', 1, 2.5, null, false, [4], $target] as $v) {
    var_dump(defaultValue($v) === $v);
}

class UpdateLifetime {
    public function __destruct() {
        echo "destroyed\n";
    }
}
$kept = defaultValue(new UpdateLifetime);
echo "retained\n";
unset($kept);
echo "done\n";
