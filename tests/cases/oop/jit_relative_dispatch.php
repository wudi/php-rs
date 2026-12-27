<?php
class DispatchBase {
    protected static function label($n) { return 'base' . $n; }

    public static function factory() {
        return static fn($n) => static::label($n);
    }

    public function pair($n) {
        return [self::label($n), static::label($n)];
    }

    public function framed($n) {
        try {
            return static::label($n);
        } finally {
            ++$this->calls;
        }
    }

    public $calls = 0;
}

class DispatchChild extends DispatchBase {
    protected static function label($n) {
        if ($n < 0) {
            throw new LogicException(static::class);
        }
        return 'child' . $n;
    }
}

function invokeFactoryResult($fn, $n) {
    return $fn($n);
}

// Switch while the closure still has a published native entry. The closure
// has no receiver, and the late-bound class can differ from its scope.
$a = DispatchBase::factory();
$b = DispatchChild::factory();
for ($i = 0; $i < 9; ++$i) {
    $label = invokeFactoryResult($a, $i);
}
var_dump($label, invokeFactoryResult($b, 0), invokeFactoryResult($a, 1));

$base = new DispatchBase;
$child = new DispatchChild;
for ($i = 0; $i < 180; ++$i) {
    $base->pair($i);
    $base->framed($i);
}
foreach ([$child, $base, $child] as $object) {
    var_dump($object->pair(7), $object->framed(8), $object->calls);
}
try {
    $child->framed(-1);
} catch (LogicException $e) {
    echo $e->getMessage(), ' ', $child->calls, "\n";
}
var_dump($base->framed(9));

// The same inherited body runs with distinct called classes. Its cold
// branch materializes the frame and must retain both lexical and late scope.
class DispatchKind {
    public static function matches($value, $inspect) {
        if ($inspect) {
            throw new LogicException(self::class . '/' . static::class . '/' . get_called_class());
        }
        return $value instanceof static;
    }
    protected function step($n) { return $n + 1; }
}
class DispatchLeft extends DispatchKind {
    private function offset($n) { return $n + 2; }
    public function run($n) { return self::offset($n) + parent::step($n); }
}
class DispatchRight extends DispatchKind {}
class DispatchLeaf extends DispatchLeft {
    public function step($n) { return -1; }
    public function offset($n) { return -2; }
}
function matchKinds($value, $inspect) {
    return (int) DispatchLeft::matches($value, false)
        + 2 * (int) DispatchRight::matches($value, $inspect);
}
$leaf = new DispatchLeaf;
$right = new DispatchRight;
$total = 0;
for ($i = 0; $i < 150; ++$i) {
    $total += matchKinds($i % 2 ? $leaf : $right, false) + $leaf->run($i);
}
var_dump($total, matchKinds(new DispatchKind, false));
try {
    matchKinds($leaf, true);
} catch (LogicException $e) {
    echo $e->getMessage(), "\n";
}
var_dump(matchKinds($right, false), $leaf->run(3));
