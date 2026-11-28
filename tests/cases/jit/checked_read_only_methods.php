<?php
class CheckedInlinePoint {
    public function __construct(public int $position) {}

    public function adjusted(int $offset): int {
        return $this->position + $offset;
    }
}

function checked_inline_method_loop(CheckedInlinePoint $point, int $rounds, int $offset): int {
    hrtime(true);
    $value = 0;
    for ($i = 0; $i < $rounds; ++$i) {
        $argument = $offset + $i;
        $value = $point->adjusted($argument);
    }
    return $value;
}

$first = new CheckedInlinePoint(7);
$second = new CheckedInlinePoint(12);
var_dump(checked_inline_method_loop($first, 100, 3));
var_dump(checked_inline_method_loop($second, 4, -2));
$first->position = PHP_INT_MAX - 50;
try {
    checked_inline_method_loop($first, 100, 0);
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}
var_dump($first->position, $second->position);
