<?php
function fallbackValue() {
    static $calls = 0;
    return 'missing' . ++$calls;
}
function lookup(array $values, $key) {
    return array_key_exists($key, $values) ? $values[$key] : fallbackValue();
}
function nonNull(array $values, $key) {
    return isset($values[$key]) ? $values[$key] : fallbackValue();
}
class Table {
    public function __construct(public array $data) {}
    public function get($key, $default) {
        return array_key_exists($key, $this->data) ? $this->data[$key] : $default;
    }
    public function read($key) {
        return isset($this->data[$key]) ? $this->data[$key] : fallbackValue();
    }
}
function externalRead($table, $key) {
    return array_key_exists($key, $table->data) ? $table->data[$key] : fallbackValue();
}

$value = 'first';
$table = new Table(['a' => &$value, 'b' => null, '07' => false, 7 => ['n' => 1]]);
for ($i = 0; $i < 220; ++$i) {
    $first = lookup($table->data, 'a');
    $second = nonNull($table->data, 'a');
    $third = $table->get('a', 'default');
    $fourth = $table->read('a');
    $fifth = externalRead($table, 'a');
}
$value = 'changed';
var_dump($first, $second, $third, $fourth, $fifth);
foreach (['a', 'b', 'absent', '07', '7', 7] as $key) {
    var_dump(lookup($table->data, $key), nonNull($table->data, $key),
        $table->get($key, 'default'), $table->read($key), externalRead($table, $key));
}
$copy = $table->get(7, null);
$copy['n'] = 2;
var_dump($table->data[7], $copy);

class Index {
    public array $keys = ['a' => 'b', 'x' => 'unknown', 'z' => 0, 'n' => null];
    public $values = ['b' => 'ok', 0 => null];
    public function lookup($key) {
        if (!isset($this->keys[$key])) return 'missing';
        $key = $this->keys[$key];
        return $this->values[$key];
    }
}
$index = new Index;
for ($i = 0; $i < 220; ++$i) $result = $index->lookup('a');
var_dump($result, $index->lookup('missing'), $index->lookup('n'), $index->lookup('z'));
set_error_handler(function ($level, $message) { echo $message, "\n"; });
var_dump($index->lookup('x'));
restore_error_handler();
$index->values = new ArrayObject(['b' => 'object']);
var_dump($index->lookup('a'));
$index->values = ['b' => &$value];
$result = $index->lookup('a');
$value = 'later';
var_dump($result, $index->lookup('a'));
