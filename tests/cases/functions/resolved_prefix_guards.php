<?php
function hit($a, $k) {
    if (is_array($a) && array_key_exists($k, $a)) return $a[$k];
    echo "fallback ", func_num_args(), "\n";
    return 'missing';
}
function reference(&$a, $k) {
    if (is_array($a) && array_key_exists($k, $a)) return $a[$k];
    $a = ['changed'];
    return 'changed';
}
function mark($v) { echo "key\n"; return $v; }
final class GuardedQueue {
    public array $items = [];
    public function read() {
        if (!$this->items) return false;
        return array_shift($this->items);
    }
    public static function fetch($a, $k) {
        if (is_array($a) && array_key_exists($k, $a)) return $a[$k];
        return 'absent';
    }
}
class BaseQueue {
    public $items = [];
    public function read() { if (!$this->items) return false; return true; }
}
class Replacement extends BaseQueue { public function read() { return 'override'; } }
class Hooked {
    public array $items { get { echo "get\n"; return []; } }
    final public function read() { if (!$this->items) return false; return true; }
}
$target = 7;
$values = ['present' => 3, 'ref' => &$target, 'nil' => null, 2 => 'two'];
foreach (['present', 'nil', 'ref', '2', 2, 'missing', 'present'] as $key) {
    var_dump(hit($values, $key), GuardedQueue::fetch($values, $key));
}
echo hit(k: mark('present'), a: $values), "\n";
echo hit(...[$values, 'present']), "\n";
echo hit($values, 'missing', 3), "\n";
var_dump(reference($values, 'missing'), $values);
$q = new GuardedQueue;
foreach ([$q, $q, new BaseQueue, new Replacement, new Hooked, new Hooked] as $obj) {
    var_dump($obj->read());
}
$q->items[] = 'next';
var_dump($q->read(), $q->read());

function with_default($a, $k) {
    if (is_array($a) && array_key_exists($k, $a)) return $a[$k];
    return 'default';
}
$target = 9;
$values = ['nil' => null, 'ref' => &$target, 'owner' => new stdClass, 0 => false];
foreach (['none', 'nil', 'ref', 'owner', '0', 'none'] as $key) {
    echo json_encode(with_default($values, $key)), "\n";
}
try {
    with_default($values, []);
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}
