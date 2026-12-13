<?php
class StaticBase {
    public static int $n;
    private static string $secret = 'initial';
    public static private(set) int $restricted = 0;
    public static mixed $payload;

    public static function replace($value) {
        static::$n = $value;
        return [self::$n, static::$n];
    }
}
class StaticShared extends StaticBase {}
class StaticChild extends StaticBase {
    public static int $n = 100;

    public static function replaceParent($value) {
        parent::$n = $value;
        return parent::$n;
    }
}

function readNumber() { return StaticBase::$n; }
function maybeNumber() { return StaticBase::$n ?? 'empty'; }
function writeNumber($value) { StaticBase::$n = $value; }
for ($i = 0; $i < 2; $i++) {
    var_dump(maybeNumber());
    try {
        readNumber();
    } catch (Error $error) {
        echo $error->getMessage(), "\n";
    }
}
writeNumber(1);
writeNumber(2);
var_dump(maybeNumber(), readNumber(), readNumber());
foreach ([StaticBase::class, StaticChild::class, StaticShared::class, StaticChild::class, StaticBase::class] as $i => $class) {
    var_dump($class::replace($i));
}
var_dump(StaticChild::replaceParent(7), StaticChild::replaceParent(8), StaticChild::$n);
writeNumber('41');
$alias =& StaticBase::$n;
writeNumber(42);
var_dump($alias, readNumber());
try {
    writeNumber('bad');
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}
var_dump($alias);
$alias = 43;
var_dump(readNumber());

$get = static function () { return StaticBase::$secret; };
$set = static function ($v) { StaticBase::$secret = $v; };
$restricted = static function ($v) { StaticBase::$restricted = $v; };
foreach ([$get, $set, $restricted] as $access) {
    $inside = $access->bindTo(null, StaticBase::class);
    var_dump($inside(1), $inside(2));
    try {
        $access(3);
    } catch (Error $error) {
        echo $error->getMessage(), "\n";
    }
    var_dump($inside(4));
}
var_dump(StaticBase::$restricted);

class StaticCleanup {
    public function __destruct() {
        var_dump(StaticBase::$payload);
        StaticBase::$payload = 'cleanup';
    }
}
function replacePayload($value) { StaticBase::$payload = $value; }
replacePayload(1);
replacePayload(new StaticCleanup);
replacePayload(2);
var_dump(StaticBase::$payload);

trait StaticTrait { public static int $v = 0; }
set_error_handler(static function ($level, $message) { echo $message, "\n"; });
for ($i = 0; $i < 2; $i++) {
    StaticTrait::$v = $i;
    var_dump(StaticTrait::$v);
}
restore_error_handler();

spl_autoload_register(static function ($name) {
    echo "load $name\n";
    class_alias(StaticChild::class, $name);
});
for ($i = 0; $i < 2; $i++) {
    StaticAlias::$n = $i;
    var_dump(StaticAlias::$n, StaticChild::$n);
}
