<?php
// Keep the callee body fixed while changing the source of its receiver.
class ReceiverItem {
    public int $base = 10;
    public function read(int $i): int { return $this->base + $i; }
    public function same(): static { return $this; }
}
class ReceiverChild extends ReceiverItem {
    public function read(int $i): int { return $this->base - $i; }
}
class ReceiverBox {
    public function __construct(public ReceiverItem $item) {}
    public function property($i) { return $this->item->read($i); }
    public function chain($i) { return $this->item->same()->read($i); }
    public function local($i) {
        $v = $this->item;
        return $v->read($i);
    }
    public function nested($i) { return $this->property($i) + 1; }
}
function fromArray($items, $i) { return $items[0]->read($i); }

$item = new ReceiverItem;
$box = new ReceiverBox($item);
$boxes = [$box, new ReceiverBox(new ReceiverChild)];
$items = [$item];
$n = 200000;
$sum = 0;
$t = hrtime(true);
switch ($argv[1]) {
    case 'property':
        for ($i = 0; $i < $n; ++$i) $sum += $box->property($i);
        break;
    case 'chain':
        for ($i = 0; $i < $n; ++$i) $sum += $box->chain($i);
        break;
    case 'nested':
        for ($i = 0; $i < $n; ++$i) $sum += $box->nested($i);
        break;
    case 'mixed':
        for ($i = 0; $i < $n; ++$i) $sum += $boxes[$i % 2]->property($i);
        break;
    case 'array':
        for ($i = 0; $i < $n; ++$i) $sum += fromArray($items, $i);
        break;
    case 'local':
        for ($i = 0; $i < $n; ++$i) $sum += $box->local($i);
        break;
}
$ns = (hrtime(true) - $t) / $n;
echo $sum, ' ', $ns, "\n";
