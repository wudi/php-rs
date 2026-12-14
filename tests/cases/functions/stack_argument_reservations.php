<?php
function reservedRow($id, $value = 'none', $tail = null) {
    if ($value === 'local') $seen = $id;
    return [$id, $value, $tail, $seen ?? null, func_get_args()];
}
function reservedSingle($v) { return func_get_args(); }
function reservedFail() { throw new Exception('stop'); }
function reservedRef(&$a, $b) { $a .= $b; }
function reservedSuspend($id) {
    return reservedRow($id, Fiber::suspend("paused $id"), tail: $id . '!');
}
class ReservedOwner {
    function __construct(public $id) {}
    function __destruct() {
        echo 'release ', $this->id, ' ', json_encode(reservedRow('again')), "\n";
    }
}
class ReservedMagic {
    function __call($name, $args) { return [$name, $args]; }
}
$first = new Fiber(fn() => reservedSuspend('a'));
$second = new Fiber(fn() => reservedSuspend('b'));
echo $first->start(), "\n", $second->start(), "\n";
$first->resume('local');
echo json_encode($first->getReturn()), "\n";
foreach ([0, 1, 2] as $i) {
    try {
        reservedRow(new ReservedOwner($i), reservedFail());
    } catch (Exception $e) {
        echo $e->getMessage(), "\n";
    }
    $args = range($i, 24);
    echo json_encode(reservedSingle($i + 1, ...$args)), "\n";
    echo json_encode(reservedRow($i + 1, tail: $i)), "\n";
    echo json_encode(reservedRow('outer', reservedRow('inner', 'local'))), "\n";
    echo json_encode((new ReservedMagic)->forward($i, $i + 1, flag: true)), "\n";
    $name = 'begin';
    reservedRef($name, strtoupper($name));
    echo $name, "\n";
}
$second->resume('finish');
echo json_encode($second->getReturn()), "\n";

function reservedAdd($a, $b) { return $a + $b; }
function reservedSubtract($a, $b) { return $a - $b; }
function switchReserved(&$name) {
    $name = 'reservedSubtract';
    return 3;
}
function resolveReserved($name) {
    $first = $name(9, switchReserved($name));
    return [$first, $name(9, 3)];
}
foreach (['reservedAdd', 'reservedSubtract', '\\RESERVEDADD', 'reservedAdd'] as $name) {
    var_dump(resolveReserved($name));
}
