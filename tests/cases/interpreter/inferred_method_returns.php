<?php
class InferredMethod {
    public $value = 5;

    public function read() { return $this->value; }
    public function offset() { return 3; }
}

class InferredOverride extends InferredMethod {
    public function read() { return 11; }
    public function offset() { return 4; }
}

function inferred_method_loop($receiver, int $rounds): int {
    hrtime(true);
    $sum = 0;
    for ($i = 0; $i < $rounds; ++$i) {
        $sum += $receiver->read() + $receiver->offset();
    }
    return $sum;
}

$receiver = new InferredMethod();
var_dump(inferred_method_loop($receiver, 120));
$receiver->value = '8';
var_dump(inferred_method_loop($receiver, 120));
var_dump(inferred_method_loop(new InferredOverride(), 120));
$receiver->value = 10;
var_dump(inferred_method_loop($receiver, 120));
