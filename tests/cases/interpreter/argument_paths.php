<?php
function argumentRead($v) { return $v; }
function argumentWrite(&$v) { return $v = ($v ?? 0) + 5; }
function readFieldArgument($object, $k, $fn) {
    return $fn($object->items[$k]);
}
function readTemporaryKey($object, $k, $fn) {
    return $fn($object->items[$k + 0]);
}
function readArrayArgument(&$row, $k, $fn) {
    return $fn($row[$k]);
}
function aliasArgument(&$v, $fn) { return $fn($v); }
class ArgumentBox {
    public array $items = [3, 5];
    function get($k, $fn) { return $fn($this->items[$k]); }
}
class ArgumentParent {
    private array $items = [8, 9];
    function get($k, $fn) { return $fn($this->items[$k]); }
}
class ArgumentChild extends ArgumentParent { public array $items = [20, 21]; }
class ArgumentProxy {
    public int $reads = 0;
    public function __get($key) { ++$this->reads; return [31, 32]; }
}
class ArgumentHooks {
    public int $reads = 0;
    public array $items { get { ++$this->reads; return [41, 42]; } }
}
$box = new ArgumentBox;
$child = new ArgumentChild;
$row = [11, 12];
$v = 1;
$sum = 0;
for ($i = 0; $i < 100; ++$i) {
    $sum += readFieldArgument($box, $i & 1, 'argumentRead');
    $sum += readTemporaryKey($box, $i & 1, 'argumentRead');
    $sum += $box->get($i & 1, 'argumentRead');
    $sum += $child->get($i & 1, 'argumentRead');
    $sum += readArrayArgument($row, $i & 1, 'argumentRead');
    $sum += aliasArgument($v, 'argumentWrite');
}
var_dump($sum, $v, aliasArgument($v, 'argumentRead'));
$saved = $box->items;
$copy = $row;
var_dump(readFieldArgument($box, 0, 'argumentWrite'), readTemporaryKey($box, 1, 'argumentWrite'));
var_dump(readArrayArgument($row, 1, 'argumentWrite'), $row, $copy, $box->items, $saved);
var_dump($child->get(0, 'argumentRead'), readFieldArgument($child, 0, 'argumentRead'));
foreach ([new ArgumentProxy, new ArgumentHooks] as $obj) {
    var_dump(readFieldArgument($obj, '1', 'argumentRead'), readTemporaryKey($obj, 0, 'argumentRead'), $obj->reads);
}
$cell = 77;
$box->items[0] =& $cell;
$key = 0;
$alias =& $key;
var_dump(readFieldArgument($box, $alias, 'argumentRead'), $cell);
set_error_handler(function ($level, $message) use ($box) {
    echo $message, "\n";
    $box->items[9] = 99;
    return true;
});
var_dump(readFieldArgument($box, 9, 'argumentRead'), readFieldArgument($box, 9, 'argumentRead'));
restore_error_handler();

function byteArgument($s, &$index) { return argumentRead($s[$index]); }
function receiveTyped(int &$n = 5, ?array &$a = null, bool &$flag = false) {
    $a[] = ++$n;
    $flag = !$flag;
    return [$n, $a, $flag];
}
function receiveDefault(array &$values = []) {
    $values[] = 1;
    return $values;
}
class ProtectedRows {
    protected $items = [70, 71];
    function read($k) { return argumentRead($this->items[$k + 0]); }
}
class MoreRows extends ProtectedRows {}
$more = new MoreRows;
for ($i = 0; $i < 90; ++$i) {
    $k = $i & 1;
    byteArgument('ok', $k);
    $a = null;
    $flag = false;
    receiveTyped($k, $a, $flag);
    receiveDefault();
    $more->read($i & 1);
}
set_error_handler(function ($level, $message) {
    echo $message, "\n";
    return true;
});
foreach ([0, 1, -1, -3, 3, -4, '1', 'bad', 4294967296, -4294967299, PHP_INT_MIN, PHP_INT_MAX] as $k) {
    try {
        echo bin2hex(byteArgument("a\0\xff", $k)), "\n";
    } catch (TypeError $e) {
        echo get_class($e), "\n";
    }
}
restore_error_handler();
var_dump(receiveDefault(), receiveDefault(), receiveTyped(), receiveTyped(flag: $flag));
$n = '8';
$a = null;
$flag = 0;
var_dump(receiveTyped($n, $a, $flag), $n, $a, $flag);
try {
    $invalid = 11;
    receiveDefault($invalid);
} catch (TypeError $e) {
    echo get_class($e), "\n";
}
var_dump($invalid, $more->read(0), $more->read(1));

function addArguments(int $left, int $right) { return $left + $right; }
function forwardAliases(&$left, &$right) { return addArguments($left, $right); }
function copyArgument($v) { return $v; }
function forwardCopy(&$value) { return copyArgument($value); }
$left = 12;
$right = 17;
for ($i = 0; $i < 100; ++$i) {
    $sum += forwardAliases($left, $right);
    $sum += forwardCopy($left);
}
var_dump($sum, forwardAliases($left, $left));
$right = '3';
var_dump(forwardAliases($left, $right), $left, $right);
$right = [];
try {
    forwardAliases($left, $right);
} catch (TypeError $e) {
    echo get_class($e), "\n";
}
$right[] = 2;
$snapshot = forwardCopy($right);
$snapshot[0] = 4;
var_dump($right, $snapshot);
