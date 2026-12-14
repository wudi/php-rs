<?php
class AliasBox {
    public $item;
}
class IntBox {
    public int $item = 2;
}
class WatchesItem {
    public function __construct(private AliasBox $owner, private bool $fail) {}
    public function __destruct() {
        echo "drop ", json_encode($this->owner->item), "\n";
        $this->owner->item = 'changed';
        if ($this->fail) throw new RuntimeException('drop');
    }
}
function replaceItem($target, $value) { $target->item = $value; }
$target = new AliasBox;
$alias =& $target->item;
foreach ([1, 2, [3], 'text', null, new stdClass] as $value) {
    replaceItem($target, $value);
    var_dump($value === $alias);
}
unset($alias);
foreach ([false, true, false] as $fail) {
    replaceItem($target, new WatchesItem($target, $fail));
    try {
        replaceItem($target, ['new']);
    } catch (RuntimeException $e) {
        echo "caught ", $e->getMessage(), "\n";
    }
    var_dump($target->item);
}
$typed = new IntBox;
$target->item =& $typed->item;
foreach (['21', 22, 'x', [], 23] as $value) {
    try {
        replaceItem($target, $value);
    } catch (TypeError $e) {
        echo $e->getMessage(), "\n";
    }
    var_dump($target->item, $typed->item);
}
unset($target->item);
replaceItem($target, 'separate');
var_dump($target->item, $typed->item);
function writeTemporaryItem($box, $i) {
    $box->item = ['index' => $i];
}
$alias =& $target->item;
for ($i = 0; $i < 8; ++$i) {
    if (($i & 3) === 0) gc_collect_cycles();
    replaceItem($target, $i);
    $snapshot = $alias;
    writeTemporaryItem($target, $i);
    var_dump($snapshot, $alias['index']);
}
