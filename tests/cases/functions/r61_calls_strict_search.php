<?php
function searches($needle, $values) {
    return [
        in_array($needle, $values, true), array_search($needle, $values, true),
        in_array($needle, $values, false), array_search($needle, $values, false),
    ];
}

$literal = "abcdefgh\0ijklmnop";
$copy = hex2bin(bin2hex($literal));
$middle = "abcdefghXijklmnop";
$last = "abcdefgh\0ijklmnoX";
$live = $copy;
$integer = PHP_INT_MIN;
$packed = [$middle, $last, &$live, $literal, '01', 1, '1', &$integer, -0.0, NAN];
$mixed = ['gone' => $copy, 'near' => $middle, 'ref' => &$live, -4 => $literal,
          '01' => &$integer, 8 => '1', 'zero' => -0.0, 'nan' => NAN];
unset($mixed['gone']);
for ($i = 0; $i < 160; ++$i) {
    $hit = searches($copy, $packed);
    $miss = searches($last, $mixed);
}
var_dump($hit, $miss);

// Give equal and unequal strings a cached key hash, then change both aliases.
$index = [$literal => 1, $copy => 2, $middle => 3, $last => 4];
foreach ([$copy, '1', 1] as $live) {
    foreach ([$packed, $mixed] as $values) {
        foreach ([$literal, $copy, $middle, $last, '01', '1', 1, PHP_INT_MIN, 0.0, NAN] as $needle) {
            echo json_encode(searches($needle, $values)), "\n";
        }
    }
    $integer = 1;
    unset($packed[1]);
}

class Item {
    public function __construct(public int $id = 7) {}
}
class EmptyItem {}
$item = new Item;
$alias = new Item(7);
$items = ['first' => &$alias, 'second' => $item];
var_dump(searches($item, $items), searches(clone $item, [$item]));
$alias = $item;
var_dump(searches($item, $items));
$side = 0;
new EmptyItem;
new EmptyItem(++$side, ++$side);
var_dump($side, (new ArrayObject($items))->count());
