<?php
function present($a, $k, &$events) {
    if (!isset($a[$k])) {
        $events[] = 'missing';
        return false;
    }
    return $a[$k];
}
function existsKey($a, $k, &$events) {
    if (!array_key_exists($k, $a)) {
        $events[] = 'absent';
        return false;
    }
    return $a[$k];
}
function different($a) {
    if (!isset($a['07'])) {
        return 'absent';
    }
    return $a['7'];
}
class Dictionary {
    public function __construct(public array $data) {}
    function read() {
        if (!isset($this->data['name'])) {
            return 'missing';
        }
        return $this->data['name'];
    }
}
class TraceOffsets implements ArrayAccess {
    function offsetExists($k): bool { echo "exists $k\n"; return true; }
    function offsetGet($k): mixed { echo "read $k\n"; return 52; }
    function offsetSet($k, $v): void {}
    function offsetUnset($k): void {}
}
$events = [];
$value = 'start';
$data = ['07' => 'text', 7 => 'integer', 'name' => &$value, 'null' => null];
$dict = new Dictionary($data);
for ($i = 0; $i < 180; $i++) {
    present($data, 'name', $events);
    existsKey($data, 'name', $events);
    $dict->read();
    different($data);
}
$copy = present($data, 'name', $events);
$value = 'changed';
var_dump($copy, $dict->read(), different($data));
foreach (['name', '07', '7', 'null', 'absent'] as $key) {
    var_dump(present($data, $key, $events), existsKey($data, $key, $events));
}
var_dump($events, present(new TraceOffsets, 'x', $events));
unset($dict->data['name']);
var_dump($dict->read());

class KeyMap {
    public function __construct(public $map) {}
    function translate($key) {
        if (!isset($this->map[$key])) {
            return [$key, false];
        }
        $key = $this->map[$key];
        return [$key, true];
    }
    function translateNull($key) {
        if (array_key_exists($key, $this->map)) {
            $key = $this->map[$key];
        }
        return $key;
    }
    function translateRef(&$key) {
        if (isset($this->map[$key])) {
            $key = $this->map[$key];
        }
    }
}
$map = new KeyMap($data);
for ($i = 0; $i < 180; ++$i) {
    $map->translate('name');
    $map->translateNull('name');
    $k = 'name';
    $map->translateRef($k);
}
var_dump($k, $map->translate('name'), $map->translate('null'), $map->translate('absent'));
var_dump($map->translateNull('null'), $map->translateNull('absent'));
$map->map = new TraceOffsets;
var_dump($map->translate('x'));
