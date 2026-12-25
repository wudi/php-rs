<?php
trait RelativeCalls {
    public static function read($n) {
        return [self::identity($n), static::label($n), self::label($n)];
    }

    public static function bound() {
        return static fn($n) => [self::identity($n), static::label($n)];
    }
}

class FirstScope {
    use RelativeCalls;

    private static function identity($n) {
        return [__CLASS__, get_called_class(), $n];
    }

    protected static function label($n) {
        return static::class . ':' . $n;
    }
}

class ChildScope extends FirstScope {
    protected static function label($n) {
        return 'child:' . $n;
    }
}

class OtherScope {
    use RelativeCalls;

    private static function identity(&$n) {
        return [__CLASS__, get_called_class(), ++$n];
    }

    protected static function label($n) {
        return 'other:' . $n;
    }
}

class MagicScope {
    private static function hidden($n) { return $n + 1; }

    public static function __callStatic($name, $args) {
        return [$name, $args];
    }
}

$first = FirstScope::bound();
$other = $first->bindTo(null, OtherScope::class);
$magic = $first->bindTo(null, MagicScope::class);
for ($i = 0; $i < 150; ++$i) {
    $a = FirstScope::read($i);
    $b = $first($i);
}
var_dump($a, $b);
for ($i = 0; $i < 150; ++$i) {
    $a = ChildScope::read($i);
    $b = OtherScope::read($i);
    $c = $other($i);
    $d = $magic($i);
}
var_dump($a, $b, $c, $d, FirstScope::read(7), $first(8));

// Keep the called class fixed and change only the access scope.
$object = new MagicScope;
$read = fn($n) => static::hidden($n);
$inside = $read->bindTo($object, MagicScope::class);
$outside = $read->bindTo($object, OtherScope::class);
for ($i = 0; $i < 150; ++$i) {
    $result = $inside($i);
}
var_dump($result, $outside(7), $inside(8));
