<?php
class CheckedInlineAccumulator {
    public int $count = 0;
    public int $position = 5;

    public function bumpAndRead(): int {
        $this->count++;
        return $this->count;
    }

    public function bumpAndAdjust(int $offset): int {
        $this->count++;
        return $this->position + $offset;
    }
}

function checked_inline_read_back(CheckedInlineAccumulator $value, int $rounds): int {
    hrtime(true);
    $last = 0;
    for ($i = 0; $i < $rounds; ++$i) {
        $last = $value->bumpAndRead();
    }
    return $last;
}

function checked_inline_adjust(CheckedInlineAccumulator $value, int $rounds): int {
    hrtime(true);
    $last = 0;
    for ($i = 0; $i < $rounds; ++$i) {
        $last = $value->bumpAndAdjust($i);
    }
    return $last;
}

$counter = new CheckedInlineAccumulator;
var_dump(checked_inline_read_back($counter, 64), $counter->count);
var_dump(checked_inline_adjust($counter, 100), $counter->count);
$counter->position = PHP_INT_MAX - 50;
try {
    checked_inline_adjust($counter, 100);
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}
var_dump($counter->count);
