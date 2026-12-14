<?php
class SlotOwner {
    function __construct(public string $name) {}
    function __destruct() { echo "release $this->name\n"; }
}
function releaseSlots($shared, &$counter, $throw) {
    $prefix = 12;
    $first = new SlotOwner("first-$counter");
    $items = [$first, new SlotOwner("array-$counter")];
    $alias =& $counter;
    $copy = $shared;
    $last = new SlotOwner("last-$counter");
    ++$alias;
    if ($throw) throw new Exception('unwind');
    return $items[1];
}
$counter = 0;
$shared = new SlotOwner('caller');
foreach ([false, true, false] as $throw) {
    try {
        $saved = releaseSlots($shared, $counter, $throw);
        echo "saved $saved->name\n";
        unset($saved);
    } catch (Exception $e) {
        echo $e->getMessage(), "\n";
    }
    echo "counter $counter\n";
}
unset($shared);

// Cross the VM stack limit and leave an undefined suffix on early return.
$locals = '';
for ($i = 0; $i < 520; ++$i) {
    $locals .= '$copy' . $i . ' = $owner;';
}
$wide = eval('return static function ($early) {
    $owner = new SlotOwner("wide");
    $items = [$owner, new SlotOwner("member")];
    if ($early) return;
    ' . $locals . '
    $last = new SlotOwner("tail");
};');
$wide(true);
$wide(false);
