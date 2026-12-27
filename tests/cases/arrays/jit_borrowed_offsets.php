<?php
class OffsetBox {
    public function __construct(public string|array $data) {}
    public function byte($i) { return $this->data[$i]; }
    public function next($i) { return $this->data[$i + 1] ?? 'end'; }
}
class OffsetHook {
    public string $data {
        get { echo "get\n"; return 'hook'; }
    }
}

function offsetRead($box, $i) { return $box->data[$i]; }
function offsetOr($box, $i) { return $box->data[$i] ?? 'absent'; }
function localByte($text, $i) { return $text[$i]; }
function lastByte($text) { return $text[strlen($text) - 1]; }

$bytes = implode('', array_map(chr(...), range(0, 255)));
$box = new OffsetBox($bytes);
$check = '';
for ($i = 0; $i < 512; ++$i) {
    $key = $i % 256;
    $check .= offsetRead($box, $key) . offsetOr($box, $key)
        . $box->byte($key) . $box->next($key - 1)
        . localByte($bytes, $key) . lastByte($bytes);
}
echo crc32($check), "\n";
$box->data = "abc";
var_dump(offsetRead($box, -1), offsetOr($box, -4), $box->next(2), localByte("a\0c", "2"));
var_dump(offsetRead(new OffsetHook, 1), offsetRead((object)['data' => 'dynamic'], 0));
$value = 'before';
$box->data = ['k' => &$value, 1 => null, '01' => 'leading'];
for ($i = 0; $i < 100; ++$i) {
    $copy = offsetRead($box, 'k');
}
$value = 'after';
var_dump($copy, offsetRead($box, 'k'), offsetOr($box, '1'), offsetOr($box, '01'));
$alias =& $box->data;
$alias = 'updated';
var_dump(offsetRead($box, 2));
set_error_handler(function ($level, $message) use ($box) {
    echo "$message\n";
    $box->data = ['changed'];
    throw new RuntimeException('stop');
});
try {
    offsetRead($box, 100);
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
}
restore_error_handler();
var_dump($box->data);
unset($box->data);
var_dump(offsetOr($box, 0));
try {
    offsetRead($box, 0);
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}

class Lookup {
    public function __construct(public array $items) {}
    public function get($key) {
        return array_key_exists($key, $this->items) ? $this->items[$key] : 'missing';
    }
    public function present($key) {
        if (!isset($this->items[$key])) {
            return 'absent';
        }
        return $this->items[$key];
    }
}
class LoggedLookup {
    public array $items {
        get { echo "read\n"; return ['k' => 'hooked']; }
    }
}
function readPresent($obj, $key) {
    if (isset($obj->items[$key])) {
        return $obj->items[$key];
    }
    return 'miss';
}
$entry = 17;
$lookup = new Lookup(['k' => &$entry, 'nil' => null, 1 => false, '01' => 'leading']);
for ($i = 0; $i < 160; ++$i) {
    $key = ['k', 'nil', 'none', '1', '01'][$i % 5];
    $row = [$lookup->get($key), $lookup->present($key), readPresent($lookup, $key)];
    if ($i >= 155) var_dump($row);
}
$copy = $lookup->present('k');
$entry = 18;
var_dump($copy, $lookup->get('k'), readPresent(new LoggedLookup, 'k'));
var_dump(readPresent((object)['items' => ['k' => 'dynamic']], 'k'));

function differentKeys($obj, $key, $other) {
    if (!isset($obj->items[$key])) return 'missing';
    return $obj->items[$other];
}
function differentSources($a, $b, $key) {
    return array_key_exists($key, $a->items) ? $b->items[$key] : 'missing';
}
$other = new Lookup(['k' => 'different']);
for ($i = 0; $i < 100; ++$i) {
    $a = differentKeys($lookup, 'k', '01');
    $b = differentSources($lookup, $other, 'k');
}
var_dump($a, $b);
