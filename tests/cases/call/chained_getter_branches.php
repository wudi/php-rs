<?php
class Item {
    public function __construct(public ?string $text) {}
    public function read(): ?string { return $this->text; }
}
class Decorated extends Item {
    public function read(): ?string { return '[' . parent::read() . ']'; }
}
class LastItem extends Item {
    public function __destruct() { echo "drop "; }
}
class Holder {
    public function __construct(public Item $item) {}
    public function item(): Item { return $this->item; }
}
function chained($holder) {
    if (null !== ($s = $holder->item->read())) {
        return $s;
    }
    return 'none';
}
function viaCall($holder) {
    static $count = 0;
    ++$count;
    if (($s = $holder->item()->read()) === null) return 'null';
    return $s;
}
function consumeLast($text) {
    $s = (new LastItem($text))->read();
    echo $s, "\n";
}
function produce($value) {
    static $calls = 0;
    ++$calls;
    if ($value === 'count') return $calls;
    if ($value === 'throw') throw new Exception('failed');
    return $value;
}
function choose($value, &$out, $bind) {
    if ($bind) $result =& $out;
    if (($result = produce($value)) !== null) return $result;
    return 'none';
}

$holder = new Holder(new Item('a'));
$sum = 0;
for ($i = 0; $i < 250; ++$i) {
    $holder->item->text = $i & 1 ? null : (string) $i;
    $sum += strlen(chained($holder)) + strlen(viaCall($holder));
    $sum += strlen(choose($holder->item->text, $out, false));
}
echo $sum, "\n";
$weak = WeakReference::create($holder->item);
$holder->item = new Decorated('changed');
var_dump($weak->get(), chained($holder), viaCall($holder));
consumeLast('last');
foreach ([null, false, 0, '', ['a'], (object) ['id' => 1], 'throw'] as $v) {
    try {
        var_dump(choose($v, $out, true) === ($v ?? 'none'), $out === $v);
    } catch (Exception $e) {
        echo $e->getMessage(), "\n";
    }
}
echo produce('count'), "\n";
