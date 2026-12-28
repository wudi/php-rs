<?php
declare(strict_types=1);

class Holder {
    public function __construct(public string|array|object|null $value) {}
    public function get(): string|array|object|null { return $this->value; }
}
class TextHolder {
    public function __construct(public string $value) {}
    public function get(): string { return $this->value; }
}
class HookHolder {
    public int $reads = 0;
    public string $value { get => 'hook' . ++$this->reads; }
    public function get(): string { return $this->value; }
}

function snapshots($holder) {
    $one = $holder->get();
    $two = $holder->value;
    return [$one, $two];
}
function forwardPair($a, $b) { return [$a, $b]; }
function collectPairs(array $items) {
    $result = [];
    foreach ($items as $key => $item) {
        [$k, $v] = forwardPair($key, $item);
        $result[$k] = $v;
    }
    return $result;
}

$holder = new Holder(null);
$text = new TextHolder('literal');
$key = str_repeat('ab', 9);
$items = [$key => $text, 4 => null, 'gone' => true, 'last' => [7]];
unset($items['gone']);
for ($i = 0; $i < 160; ++$i) {
    $holder->value = match ($i % 4) {
        0 => null, 1 => [$i], 2 => $text, 3 => str_repeat('v', $i),
    };
    $copies = snapshots($holder);
    if ($copies !== [$holder->value, $holder->value]) echo "bad copy $i\n";
    snapshots($text);
    if (collectPairs($items) !== $items) echo "bad loop $i\n";
}
$holder->value = [9];
[$first, $second] = snapshots($holder);
$first[] = 10;
var_dump($first, $second, $holder->value);
$alias =& $holder->value;
$before = snapshots($holder);
$alias = 'changed';
var_dump($before, snapshots($holder), snapshots(new HookHolder));

$dynamic = new stdClass;
$dynamic->value = str_repeat('x', 12);
function readProperty($o) { return $o->value; }
for ($i = 0; $i < 120; ++$i) readProperty($i % 2 ? $holder : $text);
var_dump(readProperty($dynamic), readProperty(new HookHolder));

// A by-value loop must separate references and keep the object alive
// until its last copy disappears, even when that object points to itself.
$cycle = new stdClass;
$cycle->self = $cycle;
$weak = WeakReference::create($cycle);
$value = 'old';
$copy = collectPairs([$key => $cycle, 'alias' => &$value, -3 => chr(0), 8 => false]);
$value = 'new';
unset($cycle);
gc_collect_cycles();
var_dump($copy['alias'], $copy[-3], $copy[8], $weak->get() === $copy[$key]);
unset($copy);
gc_collect_cycles();
var_dump($weak->get());
