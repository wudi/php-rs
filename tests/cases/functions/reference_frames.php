<?php
function transfer(&$first, $snapshot, &$last) {
    ++$first;
    $last += 2;
    return [$snapshot, $first, $last, func_get_args()];
}

class ReferenceFrame {
    public function update(&$first, $snapshot, &$last) {
        $first = 10;
        ++$last;
        return [$first, $snapshot, $last, static::class];
    }
    public function forward(&$x) {
        return $this->update($x, $x, $x);
    }
    public static function combine(int &$x, $copy, &$end) {
        ++$x;
        $end += 2;
        return [static::class, $copy, $end];
    }
}
class DerivedReferenceFrame extends ReferenceFrame {}

$x = 1;
$alias =& $x;
$obj = new DerivedReferenceFrame;
for ($i = 0; $i < 150; ++$i) {
    $value = transfer($x, $x, $x);
    $member = $obj->update($x, $x, $x);
    $forward = $obj->forward($alias);
    $x = '12';
    $static = DerivedReferenceFrame::combine($x, $x, $x);
}
var_dump($value, $member, $forward, $static, $alias);

function refArray(array &$a, array $b) {
    $a[] = 3;
    $b[] = 4;
    return $b;
}
$a = [1];
$b =& $a;
for ($i = 0; $i < 100; ++$i) {
    $a = [1, 2];
    $snapshot = refArray($a, $a);
}
var_dump($a, $b, $snapshot);

// A miss on the last argument must leave earlier arguments intact.
try {
    transfer($x, $x, 1);
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
var_dump($alias);
class TemporaryReference {
    public function __construct(private bool $print) {}
    public function apply(&$v, $copy) {
        ++$v;
        if ($this->print) {
            echo "body $v $copy\n";
            throw new LogicException('caught');
        }
    }
    public function __destruct() {
        if ($this->print) echo "destructor\n";
    }
}
for ($i = 0; $i < 150; ++$i) {
    try {
        (new TemporaryReference($i === 149))->apply($x, $x);
    } catch (LogicException $e) {
        echo $e->getMessage(), "\n";
    }
}
var_dump($alias);

// The first SEND binds an undefined local. The next two see the new
// reference as a value snapshot and as the same writable alias.
function bindFresh(&$a, $snapshot, &$b) {
    $a = 5;
    ++$b;
    return [$snapshot, $a, $b];
}
function driveFresh() {
    $result = bindFresh($v, $v, $v);
    return [$v, $result];
}
for ($i = 0; $i < 150; ++$i) {
    $fresh = driveFresh();
}
var_dump($fresh);

// Skip supplied untyped references only. A missing default or the next
// typed parameter must still be processed on every entry.
function receiveTail(&$first, &$second = 4, int &$third = 5) {
    $first += ++$second;
    return [$first, $second, ++$third, func_num_args()];
}
for ($i = 0; $i < 150; ++$i) {
    $x = 1;
    $one = receiveTail($x);
    $text = '8';
    $two = receiveTail($x, $x);
    $three = receiveTail($x, $x, $text);
}
var_dump($one, $two, $three, $alias, $text);
try {
    receiveTail($x, $x, $a);
} catch (TypeError $e) {
    echo get_class($e), " ", $alias, "\n";
}
