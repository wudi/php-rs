<?php
function receive(int &$n, ?array &$out = null, &$flag = false, array &$items = []) {
    $items[] = ++$n;
    $flag = !$flag;
    $out = [$n, $flag, count($items)];
    return $out;
}

$n = 0;
$alias =& $n;
$out = [];
$flag = false;
$items = [];
for ($i = 0; $i < 100; ++$i) {
    receive($n, $out, $flag, $items);
    receive($n);
}
var_dump($alias, $out, $flag, count($items));
var_dump(receive($n, items: $items), receive($n), count($items));
$text = '12';
var_dump(receive($text), $text);
$bad = 42;
try {
    receive($n, $bad);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump($bad, $alias);

// A supplied value must bypass default evaluation even in a compiled caller.
class ReceiveDefault {
    public static int $created = 0;

    public function __construct() {
        ++self::$created;
    }
}
function makeDefault(ReceiveDefault &$value = new ReceiveDefault) {
    return $value;
}
$object = new ReceiveDefault;
for ($i = 0; $i < 100; ++$i) {
    $same = makeDefault($object);
}
var_dump($same === $object, ReceiveDefault::$created);
var_dump(makeDefault() === $object, ReceiveDefault::$created);

function deferred($x = UNDEFINED_RECEIVE_DEFAULT) {
    return $x;
}
for ($i = 0; $i < 100; ++$i) {
    $value = deferred($i);
}
var_dump($value);
try {
    deferred();
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
var_dump(deferred(10));
