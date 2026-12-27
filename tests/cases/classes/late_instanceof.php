<?php
namespace Checks;

spl_autoload_register(function ($name) {
    echo "unexpected autoload $name\n";
});

class Base {
    public function matchesSelf() {
        return $this instanceof FutureAlias;
    }
}
class Child extends Base {}

function matchesAlias($value) {
    return $value instanceof FutureAlias;
}

function matchesInterface($value) {
    if ($value instanceof FutureInterface) {
        return 1;
    }
    return 0;
}

$child = new Child;
$hits = 0;
for ($i = 0; $i < 160; ++$i) {
    $hits += matchesAlias($child) + matchesInterface($child) + $child->matchesSelf();
}
var_dump($hits);
class_alias(Base::class, 'Checks\\futureAlias');
if (!$hits) {
    interface FutureInterface {}
    class Implementation implements FutureInterface {}
}
$implementation = new Implementation;
for ($i = 0; $i < 160; ++$i) {
    $value = $i % 2 ? $child : $implementation;
    $hits += matchesAlias($value) + matchesInterface($value) + $child->matchesSelf();
}
var_dump($hits, matchesAlias(null), matchesInterface($implementation));

class Temporary {
    public static int $drops = 0;
    public function __destruct() {
        ++self::$drops;
    }
}
function checkTemporary() {
    return new Temporary instanceof MissingType;
}
for ($i = 0; $i < 80; ++$i) {
    $hits += checkTemporary();
}
var_dump($hits, Temporary::$drops);
