<?php
declare(strict_types=1);

interface Item {}
interface Tagged extends Item {}
class ParentItem implements Tagged {}
class ChildItem extends ParentItem {}
class OtherItem implements Item {}
class Neither {}

class Slot {
    public Item $checked;
    public mixed $raw;
    public function read(): Item { return $this->raw; }
    public function put($value): void { $this->checked = $value; }
}
class HookSlot extends Slot {
    public mixed $raw {
        get {
            echo "hook\n";
            return $this->checked;
        }
    }
}
#[AllowDynamicProperties]
class DynamicSlot {
    public function read(): Item { return $this->raw; }
}

function classify($value): int {
    return ($value instanceof Item ? 1 : 0)
        + ($value instanceof ParentItem ? 2 : 0)
        + ($value instanceof Tagged ? 4 : 0);
}
function through(Item $value): Item { return $value; }
function fromSlot($slot): Item { return through($slot->read()); }
function framed($slot): int {
    try {
        return classify(fromSlot($slot));
    } finally {
        ++$GLOBALS['finished'];
    }
}

$finished = $sum = 0;
$slot = new Slot;
$items = [new ParentItem, new ChildItem, new OtherItem];
for ($i = 0; $i < 240; ++$i) {
    $slot->raw = $items[$i % 3];
    $slot->put($slot->raw);
    $sum += framed($slot) + classify($slot->checked);
}
var_dump($sum, $finished);

// Mix true and false answers at the same sites, including more receiver
// classes than there are cache lines and classes declared after warmup.
$values = [...$items, new Neither, new stdClass, new class extends ChildItem {},
    new class implements Item {}, new class {}, new class implements Tagged {},
    new class extends ParentItem {}, new class {}, new class implements Item {}];
for ($i = 0; $i < 20; ++$i) {
    $pattern = '';
    foreach ($values as $value) $pattern .= classify($value);
    $values = array_reverse($values);
}
echo $pattern, "\n";

$ref =& $slot->raw;
foreach ([new Neither, 1, null, new ChildItem] as $next) {
    $ref = $next;
    try { var_dump(framed($slot)); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
    try { $slot->put($ref); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
    try { through($ref); } catch (TypeError $e) { echo "argument rejected\n"; }
    echo get_class($slot->checked), "\n";
}

$hook = new HookSlot;
$hook->checked = new ChildItem;
$dynamic = new DynamicSlot;
$dynamic->raw = new OtherItem;
var_dump(framed($hook), framed($dynamic), $finished);

// Neither the cached type nor the getter should keep a returned object alive.
$ref = new class implements Item { public $cycle; };
$ref->cycle = $ref;
$weak = WeakReference::create(fromSlot($slot));
$ref = null;
gc_collect_cycles();
var_dump($weak->get());
