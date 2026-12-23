<?php
function visit_pairs($items) {
    $result = [];
    foreach ($items as $k => $v) {
        $result[] = [$k, $v];
    }
    return $result;
}

function visit_values($items) {
    $result = [];
    foreach ($items as $v) {
        $result[] = $v;
    }
    return $result;
}

function edit_source(&$items) {
    $out = '';
    foreach ($items as $k => $v) {
        $out .= "$k=$v;";
        unset($items[$k]);
        $items[] = 'new';
    }
    return $out;
}

$packed = [false, true, 3.5, null, 'text', 7];
unset($packed[1], $packed[4]);
$mixed = ['a' => 'A', 3 => 13, -2 => 'minus', "x\0y" => [7], '01' => null];
unset($mixed[3]);
for ($i = 0; $i < 120; ++$i) {
    visit_pairs($packed);
    visit_values($mixed);
    $copy = ['a' => 'x', 'b' => 'y'];
    edit_source($copy);
}
foreach ([$packed, $mixed, [], [9 => new stdClass, 'k' => true]] as $a) {
    var_dump(visit_pairs($a), visit_values($a));
}

// A callback can leave shared key storage even when values remain inline.
array_filter($mixed, static fn($key) => true, ARRAY_FILTER_USE_KEY);
var_dump(visit_pairs($mixed));
$number = 7;
$mixed['ref'] =& $number;
$mixed['last'] = 8;
$pairs = visit_pairs($mixed);
$values = visit_values($mixed);
$number = 42;
var_dump($pairs, $values, $mixed['ref']);
$source = ['x' => 1, 'y' => 2, 'z' => 3];
var_dump(edit_source($source), $source);

// ArrayObject can resize this particular table without separating it.
function traverse($a, $owner, $grow) {
    $sum = 0;
    foreach ($a as $key => $value) {
        $sum += $value;
        if ($grow && $key === 0) {
            for ($i = 0; $i < 80; ++$i) $owner[] = 1;
        }
    }
    return $sum;
}
$o = new ArrayObject([1, 2, 3, 4]);
for ($i = 0; $i < 150; ++$i) traverse([1, 2, 3, 4], $o, false);
$a = $o->__serialize()[1];
var_dump(traverse($a, $o, true), count($a), count($o));
