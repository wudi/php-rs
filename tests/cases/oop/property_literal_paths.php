<?php
class PathDefaults {
    public static array $paths = [
        'src'.'Dir' => __DIR__ . '/..' . '/lib',
        'nested' => [__FILE__ . ".php", 'a' . "\0" . "b", "1" . "0" => "a" . "b", "k" => "end"],
        '0'.'1' => "x"."y",
    ];
    public static string $tag = 'item' . '-id';
    public array $items = [[__DIR__ . '/one'], ['file' => (__FILE__ . '.tail')]];
    public const PATHS = [__DIR__ . '/constant', 'k' . 'ey' => __FILE__ . '/other'];
}
debug_zval_dump(PathDefaults::$paths);
debug_zval_dump(PathDefaults::$tag);
$a = new PathDefaults;
$b = new PathDefaults;
$a->items[0][0] .= '-changed';
$paths = &PathDefaults::$paths;
$paths['nested'][0] = 'changed';
$defaults = (new ReflectionClass(PathDefaults::class))->getDefaultProperties();
$defaults['paths']['nested'][1] = 'independent';
var_dump($b->items, PathDefaults::$paths, PathDefaults::PATHS);
var_dump((new ReflectionProperty(PathDefaults::class, 'paths'))->getDefaultValue());

trait TraitPaths {
    public array $files = [__CLASS__ . '/self', __DIR__ . '/other'];
}
class FirstUse { use TraitPaths; }
class SecondUse { use TraitPaths; }
var_dump((new FirstUse)->files, (new SecondUse)->files);
class LatePath {
    public array $files = [__DIR__ . '/base', LATE_PATH . '/tail'];
}
define('LATE_PATH', 'late');
var_dump((new LatePath)->files);
