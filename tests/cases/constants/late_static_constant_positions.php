<?php
// Cycle past all four cached classes, including a different declaration
// at the same position, an unevaluated expression and an inherited value.
class BaseToken {
    protected const VALUE = 1;
    public static function read() { return static::VALUE; }
}
class InheritedToken extends BaseToken {}
class FirstToken extends BaseToken { protected const VALUE = 2; }
class ShiftedToken extends BaseToken {
    public const OTHER = 900;
    protected const VALUE = 3;
}
class FormulaToken extends BaseToken { protected const VALUE = parent::VALUE + 3; }
class LastToken extends BaseToken { protected const VALUE = 5; }
class OldToken extends BaseToken {
    #[Deprecated('use a new token')]
    protected const VALUE = 6;
}
set_error_handler(function ($level, $message) {
    echo "$level $message\n";
});
$classes = [BaseToken::class, InheritedToken::class, FirstToken::class,
    ShiftedToken::class, FormulaToken::class, LastToken::class, OldToken::class];
for ($i = 0; $i < 3; ++$i) {
    foreach ($classes as $class) {
        $value = $class::read();
        echo "$class=$value\n";
    }
}
restore_error_handler();

// A new scope at the same site must not inherit private access.
class PrivateToken {
    private const ITEM = 'inside';
    public static function reader() { return static fn() => static::ITEM; }
}
class ChildToken extends PrivateToken {}
class PublicToken { public const ITEM = 'outside'; }
enum CaseToken: int { case ITEM = 7; }
$reader = PrivateToken::reader();
foreach ([PrivateToken::class, ChildToken::class, PublicToken::class,
          CaseToken::class, PrivateToken::class, ChildToken::class] as $scope) {
    try {
        $item = $reader->bindTo(null, $scope)();
        var_dump($item instanceof CaseToken ? $item->value : $item);
    } catch (Error $error) {
        echo $error->getMessage(), "\n";
    }
}

class AccessProbe {
    public static function read() { return static::TOKEN; }
}
class AllowedToken extends AccessProbe { public const TOKEN = 11; }
class HiddenToken extends AccessProbe { private const TOKEN = 12; }
foreach ([AllowedToken::class, HiddenToken::class, AllowedToken::class] as $class) {
    try {
        var_dump($class::read());
    } catch (Error $error) {
        echo $error->getMessage(), "\n";
    }
}
