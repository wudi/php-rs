<?php
declare(strict_types=1);

function changeBits($a, $mask) {
    $a['bits'] |= $mask;
    $a['-2'] &= 15;
    $a['02'] ^= $mask + 1;
    return $a;
}

function assignResult($a, $key, $value) {
    $saved = $a[$key] = $value;
    $tail = $a[] = $value;
    return [$a, $saved, $tail];
}

function putAt($a, $key, $value) {
    $saved = $a[$key] = $value;
    return [$a, $saved];
}

function recordKey($key) {
    static $calls = 0;
    ++$calls;
    $GLOBALS['registry'][$key] = true;
    $GLOBALS['dynamicRegistry'][$key] = 7;
}

class Store {
    public array $data = [];
    function put($v) {
        return $this->data[] = $v;
    }
}
function writeStore($store, $k, $v) {
    return $store->data[strtolower($k)] = strtoupper($v);
}

$registry = [];
$GLOBALS['dynamicRegistry'] = [];
$store = new Store;
$source = ['bits' => 1, -2 => 19, '02' => 5];
for ($i = 0; $i < 180; ++$i) {
    $bits = changeBits($source, 8);
    $result = assignResult($source, '02', "v$i");
    putAt([], 'key', [$i]);
    $written = writeStore($store, 'A', "v$i");
    $appended = $store->put("t$i");
    recordKey("key$i");
}
var_dump($source, $bits, $result, $written, $store->data['a'], $appended, $store->data[179]);
[$container, $saved] = putAt([], 'key', [1, 2]);
$saved[] = 3;
var_dump($container, $saved, putAt('abc', 1, 'X'));
$copy = $registry;
recordKey('extra');
recordKey('0');
recordKey('key4');
var_dump(count($registry), count($copy), $registry[0], $GLOBALS['dynamicRegistry']['extra']);
$registry =& $alias;
recordKey('linked');
var_dump($alias['linked']);

$n = 1;
$source['bits'] =& $n;
var_dump(changeBits($source, 4), $n);
var_dump(assignResult($source, 'bits', 12), $n);
var_dump(changeBits(['bits' => '3', -2 => 20, '02' => 2], 8));
set_error_handler(function ($level, $message) {
    echo $message, "\n";
    throw new Exception('stopped');
});
try {
    changeBits([], 1);
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}
restore_error_handler();
try {
    changeBits('str', 2);
} catch (Throwable $e) {
    echo get_class($e), "\n";
}

class Offsets implements ArrayAccess {
    function offsetGet(mixed $key): mixed { echo "get $key\n"; return 3; }
    function offsetSet(mixed $key, mixed $value): void { echo "set $key=$value\n"; }
    function offsetExists(mixed $key): bool { return true; }
    function offsetUnset(mixed $key): void {}
}
changeBits(new Offsets, 8);
[, $first, $second] = assignResult(new Offsets, 'item', 19);
var_dump($first, $second);

class Retired {
    function __destruct() { echo "retired\n"; }
}
[$container, $saved] = putAt([], 'key', new Retired);
unset($container);
echo "still held\n";
unset($saved);
$store->data['a'] = new Retired;
var_dump(writeStore($store, 'A', 'last'));
class HookStore {
    public array $data {
        get { echo "get hook\n"; return []; }
    }
}
class LockedStore {
    public readonly array $data;
    function __construct() { $this->data = []; }
}
foreach ([new HookStore, new LockedStore] as $other) {
    try {
        writeStore($other, 'A', 'blocked');
    } catch (Throwable $e) {
        echo get_class($e), "\n";
    }
}
