<?php
trait DefaultTrait {
    public static $marker = __CLASS__ . '/trait';
}
class ParentDefaults {
    private static $secret = 'parent';
    const EARLY = 'parent';
    public static $inherited = [self::PREFIX . '/path', self::EARLY];
    public const PREFIX = 'base';
}
class ChildDefaults extends ParentDefaults {
    use DefaultTrait;
    public const PREFIX = 'child', EARLY = 'child';
    public static $path = [__DIR__ . '/path', __FILE__ . '/name'];
    public static $late = [DEFAULT_SALT . '-tag'];
    public static ?int $absent;
    public static $implicit;
    public int $ordinary = 42;
}
$late = new ReflectionProperty(ChildDefaults::class, 'late');
var_dump($late->hasDefaultValue());
define('DEFAULT_SALT', 'declared');
$ref =& ChildDefaults::$path;
$ref[1] = 'changed';
ChildDefaults::$absent = 2;
ChildDefaults::$implicit = 3;
ChildDefaults::$marker = 'changed';
ChildDefaults::$inherited[0] = 'changed';
ChildDefaults::$late = ['changed'];
$rc = new ReflectionClass(ChildDefaults::class);
foreach (['path','absent','implicit','marker','inherited','late','ordinary'] as $name) {
    $p = $rc->getProperty($name);
    echo $name, ' ';
    var_dump($p->hasDefaultValue());
    if ($p->hasDefaultValue()) {
        var_dump($p->getDefaultValue());
    }
}
$all = $rc->getDefaultProperties();
ksort($all);
var_dump($all);
$all['path'][1] = 'other';
var_dump($rc->getDefaultProperties()['path'], $ref, ChildDefaults::$inherited);

define('STATIC_DEFAULT', 2);
class ConvertedDefault {
    public static float $amount = STATIC_DEFAULT;
}
$converted = new ReflectionClass(ConvertedDefault::class);
var_dump($converted->getStaticProperties(), $converted->getDefaultProperties());
class WrongDefault {
    public static string $value = STATIC_DEFAULT;
}
try {
    (new ReflectionClass(WrongDefault::class))->getDefaultProperties();
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
