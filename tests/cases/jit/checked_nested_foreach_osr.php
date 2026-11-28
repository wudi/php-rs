<?php
function checked_nested_total(array $items): void {
    $total = 0;
    for ($round = 0; $round < 64; ++$round) {
        foreach ($items as $key => $item) {
            $total += $key + (int)$item;
        }
    }
    var_dump($total, $key, $item, $items[61]);
}

$items = range(1, 96);
checked_nested_total($items);
$items[61] = 0.5;
checked_nested_total($items);
