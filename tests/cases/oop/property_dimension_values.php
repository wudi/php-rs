<?php
class ItemStack {
    protected array $items = [0, 1];
    public $source = 3;
    public function store($index) { $this->items[$index] = $this->source; }
    public function storeLocal($index, $value) { $this->items[$index] = $value; }
    public function all() { return $this->items; }
    public function &element($index) { return $this->items[$index]; }
    public function remove($index) { unset($this->items[$index]); }
}
class ChildStack extends ItemStack {}
class StackCleanup {
    public function __destruct() {
        global $stack;
        echo "removed ", $stack->all()[1], "\n";
        $stack->storeLocal(1, 'updated');
    }
}
$stack = new ChildStack;
$stack->store(0);
$snapshot = $stack->all();
foreach ([null, false, 1.5, 9, 'text', [7], (object) ['v' => 42]] as $value) {
    $stack->source = $value;
    $stack->store(0);
    $stack->storeLocal(1, $value);
    var_dump($stack->all()[0] === $value, $stack->all()[1] === $value);
}
var_dump($snapshot);
$element =& $stack->element(0);
$stack->source = 'reference';
$stack->store(0);
var_dump($element);
$stack->remove(0);
$stack->source = 33;
$stack->store(0);
$stack->store(-1);
$stack->source = 44;
$stack->store(-1);
$stack->storeLocal(1, new StackCleanup);
$stack->store(1);
var_dump($stack->all(), $element);
class BucketHolder {
    public array $items = [0, 1, 2];
}
$box = new BucketHolder;
$box->items[1] = $box->items;
$box->items[0] = $box->items[1][1] + 20;
$box->items[2] = (string) $box->items[0];
var_dump($box->items);

class OtherBucketHolder {
    public int $marker = 12;
    public array $items = [8];
}
function takeItem($item) { return $item; }
function readItemAtSite($o) { return takeItem($o->items[0]); }
function writeItemAtSite($o, $n) { $o->items[0] = $n + 3; }
$other = new OtherBucketHolder;
for ($i = 0; $i < 6; $i++) {
    $target = ($i & 1) ? $box : $other;
    writeItemAtSite($target, $i);
    var_dump(readItemAtSite($box), readItemAtSite($other), $other->marker);
}
unset($box->items);
try { readItemAtSite($box); } catch (Error $e) { echo $e->getMessage(), "\n"; }
writeItemAtSite($box, 19);
var_dump($box->items);

class PrivateBucket {
    private array $items = [17];
}
$private = new PrivateBucket;
$reader = static function ($o) { return takeItem($o->items[0]); };
$writer = static function ($o, $n) { $o->items[0] = $n + 2; };
$boundRead = $reader->bindTo(null, PrivateBucket::class);
$boundWrite = $writer->bindTo(null, PrivateBucket::class);
foreach ([1, 2, 3] as $n) {
    $boundWrite($private, $n);
    var_dump($boundRead($private));
    try { $reader($private); } catch (Error $e) { echo $e->getMessage(), "\n"; }
    try { $writer($private, 2); } catch (Error $e) { echo $e->getMessage(), "\n"; }
}
$ghost = (new ReflectionClass(BucketHolder::class))->newLazyGhost(
    function ($target) {
        echo "initialize\n";
        $target->items = [5];
    }
);
writeItemAtSite($ghost, 18);
var_dump(readItemAtSite($ghost));

$packed = new BucketHolder;
$snapshot = $packed->items;
foreach ([10, 11, 12] as $n) {
    $packed->items[0] = $n;
    $packed->items[1] = 13;
}
var_dump($snapshot, $packed->items);
foreach ($packed->items as $key => $old) {
    $packed->items[2] = $key;
    echo "$key=$old\n";
}
$linked =& $packed->items;
$first =& $linked[0];
foreach ([20, 21] as $n) {
    $packed->items[0] = $n;
    $packed->items[2] = 22;
}
var_dump($first, $linked, $snapshot);
