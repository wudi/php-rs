<?php
// Frame storage must retain parameter order, named gaps, references, extra
// arguments and captured variables when the call's argument buffer is moved.
function describe($first, $second = 'default', $third = null) {
    var_dump(func_num_args(), func_get_args(), [$first, $second, $third]);
}
describe(1);
describe(third: 3, first: 1);
describe(1, 2, 3, 4, 5);
function change(int &$value, int $by = 2): int {
    $value += $by;
    return $value;
}
$value = 10;
var_dump(change($value), $value);
function extras(...$values) { var_dump($values); }
extras(1, 2, named: 3);
$captured = 7;
$closure = function ($value = 2) use (&$captured) {
    $captured += $value;
    return [$value, $captured, func_get_args()];
};
var_dump($closure(), $closure(3));
function suspended($value, $other = 9) {
    yield $value;
    yield $other;
    yield func_get_args();
}
var_dump(iterator_to_array(suspended(4)));
$_GET = ['probe' => 11];
function withGlobal($value) { return [$value, $_GET['probe']]; }
var_dump(withGlobal(5));
class ArgumentLifetime {
    public function __construct(public string $name) {}
    public function __destruct() { echo 'destroy ', $this->name, "\n"; }
}
function consume($object) { echo 'consume ', $object->name, "\n"; }
consume(new ArgumentLifetime('temporary'));
echo "done\n";
try { change($value, 'invalid'); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
