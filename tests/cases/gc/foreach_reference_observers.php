<?php
// Observable roots and destruction while arrays are being traversed.
class Watch {
    public function __construct(public string $name, public mixed $link = null) {}
    public function __destruct() { echo "D:", $this->name, "\n"; }
}

echo "shared\n";
$source = [new Watch('shared')];
$copy = $source;
foreach ($source as &$item) { echo $item->name, "\n"; $item = new Watch('replacement'); break; }
unset($item);
echo $copy[0]->name, "\n";

echo "nested\n";
$ring = [];
$ring['self'] =& $ring;
$ring['watch'] = new Watch('ring');
$weak = WeakReference::create($ring['watch']);
foreach ($ring as $key => $value) { gc_collect_cycles(); echo $key, "\n"; if ($key === 'watch') break; }
unset($ring, $value);
gc_collect_cycles();
var_dump($weak->get() === null);

echo "throw\n";
try {
    $a = [new Watch('throw')];
    foreach ($a as &$v) { throw new Exception('x'); }
} catch (Exception $e) { echo $e->getMessage(), "\n"; }
unset($v, $a);

echo "fiber\n";
$f = new Fiber(function () {
    $a = [new Watch('fiber')];
    foreach ($a as $v) { Fiber::suspend($v->name); gc_collect_cycles(); }
});
echo $f->start(), "\n";
echo $f->resume(), "\n";
gc_collect_cycles();

echo "dtor\n";
$owner = new Watch('owner');
$owner->link = $owner;
$weak = WeakReference::create($owner);
foreach ([$owner] as $seen) { unset($owner); gc_collect_cycles(); echo $seen->name, "\n"; }
unset($seen);
gc_collect_cycles();
var_dump($weak->get() === null);
