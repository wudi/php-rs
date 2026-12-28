<?php
class DimensionBox {
    public array $items = ['sum' => 1, 'text' => 'a'];
    public ?int $number = null;
    public function &__get($name) { return $this->items; }
}
function changeDimensions($box, $key, $amount) {
    $before = $box->items;
    $sum = ($box->items[$key] += $amount);
    $box->alias['text'] .= $sum;
    $box->items[] = $sum;
    return [$before, $sum, $box->items];
}
for ($i = 0; $i < 64; ++$i) $result = changeDimensions(new DimensionBox, 'sum', $i);
var_dump($result);
$box = new DimensionBox;
$alias =& $box->items['sum'];
var_dump(changeDimensions($box, 'sum', 4), $alias);
set_error_handler(function ($level, $message) use ($box) {
    echo $message, "\n";
    $box->items = ['new' => 9];
});
$box->items['missing'] += 1;
var_dump($box->items);
restore_error_handler();
try {
    $box->number['key'] = 1;
} catch (Throwable $e) {
    echo $e::class, ' ', $e->getMessage(), "\n";
}
set_error_handler(function ($level, $message) { echo $message, "\n"; });
$box->number['key'] += 1;
$other = new DimensionBox;
$ref =& $other->number;
$ref['key'] += 2;
restore_error_handler();
var_dump($box->number, $other->number);
