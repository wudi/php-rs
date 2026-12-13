<?php
class SharedSource {
    public int $number = 3;
}
function assignText(&$ref) {
    try {
        $ref = 'text';
        echo "released\n";
    } catch (TypeError $e) {
        echo "protected\n";
    }
}
foreach (['clone', 'bind', 'serialize'] as $mode) {
    $first = new SharedSource;
    foreach ($first as &$value) {
        $alias =& $value;
    }
    $again =& $first->number;
    if ($mode === 'clone') {
        $second = clone $first;
    } else {
        $second = new SharedSource;
        $second->number =& $alias;
        $second->number =& $alias;
        if ($mode === 'serialize') {
            [$first, $second] = unserialize(serialize([$first, $second]));
            $alias =& $first->number;
        }
    }
    unset($value, $again, $first);
    assignText($alias);
    var_dump($second->number);
    unset($second);
    assignText($alias);
    unset($alias);
}
