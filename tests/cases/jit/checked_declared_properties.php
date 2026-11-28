<?php
class CheckedPropertyCounter {
    public int $value = 1;

    public function add(int $delta): int {
        $this->value += $delta;
        return $this->value;
    }

    public function read(): int {
        return $this->value;
    }

    public function postIncrement(): int {
        return $this->value++;
    }

    public function preDecrement(): int {
        return --$this->value;
    }
}

function checked_counter_store(CheckedPropertyCounter $counter, int $value): int {
    $counter->value = $value;
    return $counter->value;
}

function checked_counter_read(CheckedPropertyCounter $counter): int {
    return $counter->value;
}

function checked_counter_loop(CheckedPropertyCounter $counter, int $steps): int {
    hrtime(true);
    for ($i = 0; $i < $steps; ++$i) {
        $counter->value += 1;
    }
    return $counter->value;
}

$counter = new CheckedPropertyCounter;
$store = 'checked_counter_store';
$read = 'checked_counter_read';
$addMethod = 'add';
$readMethod = 'read';
$post = 'postIncrement';
$pre = 'preDecrement';
for ($i = 0; $i < 24; ++$i) {
    $store($counter, 4);
    $counter->$addMethod(1);
    $read($counter);
    $counter->$readMethod();
    $counter->$post();
    $counter->$pre();
}
var_dump(checked_counter_store($counter, 10));
var_dump($counter->add(2), $counter->read(), checked_counter_read($counter));
var_dump($counter->postIncrement(), $counter->preDecrement());
var_dump(checked_counter_loop($counter, 100));
$alias =& $counter->value;
var_dump($counter->add(3), $alias);
unset($alias);
$overflow = new CheckedPropertyCounter;
$overflow->value = PHP_INT_MAX;
try {
    $overflow->add(1);
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}
var_dump($overflow->value, $counter->value);
