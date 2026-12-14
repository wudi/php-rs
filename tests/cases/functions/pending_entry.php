<?php
function pendingInput($value) { return $value; }
function pendingReceive($a, $b = 'default', $c = 8) {
    return [$a, $b, $c, func_get_args()];
}
function pendingTyped($a, int $b, &$c, ...$rest) {
    $c += $b;
    return [$a, $c, $rest];
}
class PendingDefault {
    function __construct() { echo "default\n"; }
}
class PendingReceiver {
    public function __construct(public $a, public $b = new PendingDefault) {}
    public function values($first, $second, $third = 'tail') {
        return [$this->a, $this->b instanceof PendingDefault, $first, $second, $third];
    }
}
$call = 'pendingReceive';
$closure = static function ($a, $b = null) { return [$a, $b]; };
foreach ([null, false, 0, 'input'] as $value) {
    var_dump(pendingReceive(pendingInput($value)));
    var_dump($call(pendingInput($value), pendingInput(false), 2, 3));
    var_dump(pendingReceive(pendingInput($value), c: 9));
    var_dump(pendingReceive(...[$value, null]));
    var_dump($closure(pendingInput($value), $value));
    $object = new PendingReceiver(pendingInput($value));
    var_dump($object->values(pendingInput(0), pendingInput($value)));
    $number = 12;
    var_dump(pendingTyped(pendingInput($value), '3', $number, 4, 5), $number);
    try {
        pendingTyped(pendingInput($value), [], $number);
    } catch (TypeError $e) {
        echo $e->getMessage(), "\n";
    }
}
