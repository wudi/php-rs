<?php
function receiveItems($items) { return $items; }
function changeItems(&$items) { $items[0] += 10; }
function sendItems($object, $callable) { return $callable($object->items); }
function storeItem($object, $key, $value) { $object->items[$key] = $value; }
class DirectItems {
    public array $items = [1, 2];
    function store($key, $value) { $this->items[$key] = $value; }
    function read() { return receiveItems($this->items); }
}
$box = new DirectItems;
$copy = $box->read();
for ($i = 0; $i < 8; ++$i) {
    $box->store($i & 1, $i);
    storeItem($box, 1, $i + 10);
}
var_dump($copy, sendItems($box, 'receiveItems'));
$snapshot = sendItems($box, 'receiveItems');
sendItems($box, 'changeItems');
var_dump($snapshot, $box->read());
$alias =& $box->items[1];
storeItem($box, 1, 33);
var_dump($alias);
unset($box->items[0]);
storeItem($box, 0, 22);
storeItem($box, -1, 44);
storeItem($box, 'key', 55);
var_dump($box->read());

class PrivateItems {
    private array $items = [3];
    public function read() { return receiveItems($this->items); }
    public function store($value) { $this->items[0] = $value; }
}
class OtherItems extends PrivateItems {
    public array $items = [9];
}
$other = new OtherItems;
$other->store(12);
storeItem($other, 0, 24);
var_dump($other->read(), sendItems($other, 'receiveItems'));

class GuardedItems {
    public private(set) array $items = [0];
}
class FrozenItems {
    public function __construct(public readonly array $items = [0]) {}
}
class HookItems {
    public array $items { get { echo "get\n"; return [4]; } }
}
class MagicItems {
    public function __get($key) { echo "read $key\n"; return [8]; }
}
class UninitializedItems {
    public array $items;
}
set_error_handler(static function ($level, $message) { echo $message, "\n"; });
foreach ([new GuardedItems, new FrozenItems, new HookItems, new MagicItems, new UninitializedItems] as $obj) {
    try {
        var_dump(sendItems($obj, 'receiveItems'));
    } catch (Error $e) { echo $e->getMessage(), "\n"; }
    try {
        storeItem($obj, 0, 7);
    } catch (Error $e) { echo $e->getMessage(), "\n"; }
    var_dump($obj->items);
}
restore_error_handler();
class ItemCleanup {
    public function __destruct() { echo "free item\n"; }
}
$box->items = [new ItemCleanup];
storeItem($box, 0, 60);
var_dump($box->items);

// A packed append can reuse a bucket only after separating shared arrays.
// A failed guard must leave a temporary available to the ordinary write.
function appendItem($box, $value) { $box->items[] = $value; }
function appendPair($box, $key) { $box->items[] = [$key, $key + 1]; }
$box = new DirectItems;
$before = $box->items;
for ($i = 0; $i < 10; ++$i) {
    appendItem($box, [$i]);
    appendPair($box, $i);
}
var_dump($before, count($box->items), $box->items[7], $box->items[8], $box->items[16]);
$box->items = [1];
$box->items[] = $box->items;
$box->items[] = new ItemCleanup;
var_dump($box->items[1]);
unset($box->items[2]);
appendPair($box, 4);
var_dump(array_keys($box->items), $box->items[3]);
$alias =& $box->items;
appendItem($box, ['shared']);
var_dump($alias[4]);
foreach ([new GuardedItems, new FrozenItems] as $obj) {
    try {
        appendItem($obj, [5]);
    } catch (Error $e) { echo $e->getMessage(), "\n"; }
    var_dump($obj->items);
}
