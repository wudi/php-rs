<?php
class CheckedProperty {
    public ?bool $flag = false;
    public array $items = [0, 1, null];
}
function matchesFlag($o, $other) {
    if ($o->flag === $other) return 'equal';
    return 'different';
}
function differsFlag($o, $other) {
    if ($other !== $o->flag) return 'different';
    return 'equal';
}
function inspectFlag($o, $other) {
    foreach (['matchesFlag', 'differsFlag'] as $test) {
        try {
            var_dump($test($o, $other));
        } catch (Error $e) {
            echo $e->getMessage(), "\n";
        }
    }
}
$o = new CheckedProperty;
inspectFlag($o, false);
$alias =& $o->flag;
inspectFlag($o, false);
$alias = null;
inspectFlag($o, null);
unset($o->flag);
inspectFlag($o, null);
$o->flag = true;
inspectFlag($o, true);
var_dump($alias);
function readItems($o) {
    $sum = 0;
    for ($i = 0; $i < 8; ++$i) {
        if (isset($o->items[$i & 3])) $sum += $o->items[$i & 3];
        if (empty($o->items[$i & 3])) ++$sum;
        $sum += $o->items[$i & 3] ?? 10;
    }
    return $sum;
}
var_dump(readItems($o));
$items =& $o->items;
$items[1] = 7;
var_dump(readItems($o));
function testLoop($o) {
    $count = 0;
    do {
        ++$count;
        $o->flag = $count < 3;
    } while ($o->flag);
    do {
        ++$count;
    } while (isset($o->items[6 - $count]));
    return $count;
}
var_dump(testLoop($o), testLoop($o));
