<?php
// Retire shared string and array owners before reaching a typed reference.
class PayloadOwner {
    public string $label;
    public array $rows;
    public array $snapshot;
    public int $number = 7;
    public $first;
    public $last;
}

class PayloadChild {
    public function __construct(public string $name) {}
    public function __destruct() {
        echo $this->name, "\n";
    }
}

foreach ([false, true] as $clone) {
    $owner = new PayloadOwner();
    $key = str_repeat("x\0", 5);
    $owner->label = $key;
    $rows = [];
    for ($i = 0; $i < 32; ++$i) {
        $rows[$i === 3 ? $key : "field.$i"] = $i;
    }
    unset($rows['field.8'], $rows['field.13']);
    $owner->rows = $owner->snapshot = $rows;
    $number =& $owner->number;
    $owner->first = new PayloadChild('first');
    $owner->last = new PayloadChild('last');
    $other = $clone ? clone $owner : null;
    foreach ($owner->rows as $name => $value) {
        unset($owner->rows[$name]);
        if ($name === $key) break;
    }
    var_dump(isset($owner->rows[$key]), $owner->snapshot[$key], array_sum($owner->rows));
    unset($owner);
    try {
        $number = 'released';
    } catch (TypeError $e) {
        echo "still typed\n";
    }
    var_dump($number);
    unset($other);
    $number = 'free';
    var_dump($number, $rows[$key]);
    unset($number);
}
