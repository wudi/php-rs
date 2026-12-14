<?php
function entryMixed($a, $b, int $c, $d = 10, $e = ['base']) {
    $e[] = $d;
    return [$a, $b, $c, $e, func_num_args()];
}
function entryOptional($a = 1, $b = 2, $c = 3) {
    return [$a, $b, $c, func_get_args()];
}
function entryMissing($a, $b, $c) {
    return [$a, $b, $c];
}
function entryReference($a, &$b = 1, $c = 'key') {
    $b += $a;
    return [$b, $c];
}

for ($i = 0; $i < 3; ++$i) {
    var_dump(entryMixed($i, 5, '6'), entryOptional($i, 5), entryOptional(c: $i));
    var_dump(entryMixed($i, 5, 7, e: []), entryReference($i));
}
$v = 8;
var_dump(entryReference(3, $v), $v);
foreach ([1, 2] as $n) {
    try {
        entryMissing($n, 2);
    } catch (ArgumentCountError $error) {
        echo $error->getMessage(), "\n";
    }
    try {
        entryMixed($n, 2, []);
    } catch (TypeError $error) {
        echo $error->getMessage(), "\n";
    }
}

class EntryDefault {
    function __construct() { echo "default\n"; }
}
class EntryBase {
    function instance($a, $b, $c = new EntryDefault) {
        return [$a, $b, get_class($c)];
    }
    static function label($a, $b = 'optional') {
        return [static::class, $a, $b];
    }
}
class EntryChild extends EntryBase {}
$object = new EntryChild;
$dynamic = 'entryOptional';
$closure = static function ($a, $b = 4) { return $a + $b; };
for ($i = 0; $i < 3; ++$i) {
    var_dump($object->instance($i, 3), EntryChild::label($i), $dynamic($i), $closure($i));
}
