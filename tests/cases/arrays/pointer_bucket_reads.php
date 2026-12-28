<?php
function walk_pointer(array $a): void {
    $copy = $a;
    foreach (['current', 'next', 'next', 'next', 'prev', 'end', 'prev',
              'prev', 'prev', 'reset', 'end'] as $move) {
        $result = $move($a);
        echo json_encode([$move, $result, key($a), current($a), key($copy), current($copy)]), "\n";
    }
}

$value = 'before';
$packed = ['gap', false, 'gap', &$value, null, 'tail'];
unset($packed[0], $packed[2], $packed[5]);
$mixed = ['gone' => 0, 'a' => &$value, -1 => 'gap', 8 => false, 'b' => null];
unset($mixed['gone'], $mixed[-1]);
walk_pointer([]);
walk_pointer($packed);
walk_pointer($mixed);

$alias =& $packed;
$copy = $packed;
var_dump(next($alias), key($packed), key($copy));
$value = 'after';
var_dump(current($packed), next($copy), end($mixed), prev($mixed), reset($mixed));
$self = ['first'];
$self[] =& $self;
var_dump(count(end($self)), key($self), count(current($self)), prev($self));
