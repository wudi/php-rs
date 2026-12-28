<?php
// The same write site sees replacements, vacant slots and a full table with holes.
function writeCopy(array $source, $key, $value): array {
    $source[$key] = $value;
    return $source;
}

$base = ['a' => 1, 'b' => 2, 'c' => 3, 'd' => 4, 'e' => 5, 'f' => 6, 'g' => 7, 'h' => 8];
unset($base['b'], $base['e']);
next($base);
$empty = ['gone' => 1, 9 => 2];
unset($empty['gone'], $empty[9]);
for ($i = 0; $i < 96; ++$i) {
    $source = match ($i % 3) {
        0 => $base,
        1 => ['a' => 1, 'c' => 3, 'h' => 8],
        2 => $empty,
    };
    $key = ['a', 'b', 'new', "k\0", '07', '7', -2][$i % 7];
    $copy = writeCopy($source, $key, [$i]);
    $copy[] = 'end';
    if ($i >= 75) echo json_encode([$source, key($source), $copy, key($copy)]), "\n";
}

foreach ([['first'], ['first' => 1]] as $one) {
    next($one);
    $copy = writeCopy($one, 'second', 2);
    var_dump(key($one), key($copy));
}

#[AllowDynamicProperties]
class ProbeRow {
    public int $number = 5;
    public string $missing;
    public array $data = [];
    public array $snapshot {
        get => $this->data;
    }
}

$row = new ProbeRow;
$row->extra = 'dynamic';
$row->data['typed'] =& $row->number;
$sole =& $row->data['sole'];
$sole = 1;
unset($sole);
$other = clone $row;
$other->data = writeCopy($other->snapshot, 'sole', 7);
$other->data['typed']++;
$alias =& $other->data['typed'];
unset($row);
try { $alias = []; } catch (TypeError $e) { echo "typed\n"; }
var_dump($other->data, $other->number, $other->extra, isset($other->missing));
unset($other);
$alias = [];
var_dump($alias);

// Shared children become final partway through a walk. Resume every suffix.
class ReleaseMarker {
    public function __construct(public string $label) {}
    public function __destruct() { echo "drop $this->label\n"; }
}
function releaseTree($flag, $number, $byte, $text, $throw) {
    $child = [[new ReleaseMarker($text)], 'last' => new ReleaseMarker('child tail')];
    $tree = ['first' => $child, 'gap' => 1, -1 => $child, 'last' => new ReleaseMarker('parent tail')];
    unset($child, $tree['gap']);
    $cycle = new stdClass;
    $cycle->back = [$cycle];
    $weak = WeakReference::create($cycle);
    unset($cycle);
    gc_collect_cycles();
    var_dump($weak->get(), $flag, $number, $byte);
    if ($throw) throw new Exception('unwind');
}
releaseTree(true, 3, 'x', 'normal', false);
try { releaseTree(false, 4, '', 'exception', true); }
catch (Exception $e) { echo $e->getMessage(), "\n"; }
