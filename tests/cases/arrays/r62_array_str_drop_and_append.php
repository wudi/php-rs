<?php
final class DropMarker {
    public ?self $self = null;
    public function __construct(public string $id) {}
    public function __destruct() { echo "drop $this->id\n"; }
}

function releaseTree() {
    $shared = [new DropMarker('shared'), ['x', 'y']];
    $ref = [new DropMarker('ref')];
    $object = new DropMarker('repeated');
    $tree = [
        'before' => new DropMarker('before'),
        3 => [$shared, $object, 's', 7, false],
        "key\0" => ['nested' => [new DropMarker('nested')], 'alias' => &$ref],
        'again' => $shared,
        9 => $object,
        'last' => new DropMarker('last'),
    ];
    $copy = $tree;
    unset($copy[3], $object);
    $copy["key\0"]['alias'][] = 'written';
    var_dump($ref[1], $tree["key\0"]['alias'][1]);
    unset($tree);
    echo "release copy\n";
    unset($copy);
    echo "release shared\n";
    unset($shared, $ref);
}
releaseTree();

// Repeated children become unique at different depths during the same walk.
$child = [['leaf' => new DropMarker('deep')]];
for ($i = 0; $i < 48; ++$i) {
    $child = $i % 2 ? [$child, 'tail'] : ['inner' => $child, 17 => null];
}
$tree = [$child, 'between' => new DropMarker('between'), $child, new DropMarker('after')];
unset($child, $tree);

// Releasing the last outside owners must still buffer a cyclic object.
gc_collect_cycles();
$cycle = new DropMarker('cycle');
$cycle->self = $cycle;
$weak = WeakReference::create($cycle);
$box = [[$cycle], $cycle, 'again' => $cycle];
unset($cycle, $box);
var_dump($weak->get() !== null);
gc_collect_cycles();
var_dump($weak->get() === null);

function appendPieces(string $start, array $pieces) {
    $s = $start;
    $held = [$s => $s];
    $parts = [$s];
    foreach ($pieces as $i => $piece) {
        if ($i % 4 === 1) {
            $held[$s] = $s;
        }
        $parts[] = $piece;
        $joined = $s . $piece;
        $s .= $piece;
        if ($s !== $joined || $s !== implode('', $parts)) {
            echo "mismatch $i\n";
        }
        echo strlen($s), '/', (int) (preg_match('//u', $s) === 1), ' ';
    }
    $s .= $s;
    foreach ($held as $key => $old) {
        if ($old !== (string) $key || $held[$old] !== $old) {
            echo "key changed\n";
        }
    }
    echo count($held), ' ', strlen($s), ' ', bin2hex(substr($s, -10)), "\n";
}

$pieces = ['', 'a', 'é', "\0", "\xc3", "\xa9", '中', "\xff", ''];
foreach ([3, 4, 8, 16, 32, 63, 64, 65, 3072, 16384] as $size) {
    $pieces[] = str_repeat(chr(65 + $size % 26), $size);
}
foreach (['', 'π', "\xff", "abc\0", str_repeat('b', 33)] as $start) {
    appendPieces($start, $pieces);
}

$base = memory_get_usage();
$values = [];
for ($i = 0; $i < 32; ++$i) {
    $s = str_repeat('x', 256);
    for ($j = 0; $j < 8; ++$j) {
        $s .= (string) $j;
    }
    $values[] = [$s, [$s], $s];
}
$live = memory_get_usage();
unset($s, $values);
var_dump($live > $base, memory_get_usage() < $live);

// Keep the physical tail live so the next insert compacts a full table.
// Exercise both a reused probe buffer and a smaller replacement.
foreach ([8, 64, 128, 256] as $size) {
    $map = [17 => 'first'];
    for ($i = 1; $i < $size; ++$i) {
        $map["k$i"] = $i;
    }
    for ($i = 2; $i < $size - 1; ++$i) {
        unset($map["k$i"]);
    }
    next($map);
    $snapshot = $map;
    $map['k1'] = -1;
    $map["key\0"] = 11;
    $map[] = 12;
    $map['k2'] = 13;
    var_dump(key($map), current($map), next($map), key($map),
             key($snapshot), current($snapshot), serialize($snapshot), serialize($map));
    for ($i = 1; $i < $size; ++$i) {
        $map["k$i"] = $i + 1;
    }
    var_dump(count($map), $map["k1"], $map["k" . ($size - 1)], array_key_last($map));
}

foreach ([[1, 2, 3], ['a', 'b', 'c'], [['nested'], 2, 'three']] as $packed) {
    unset($packed[1]);
    end($packed);
    next($packed);
    $snapshot = $packed;
    $packed[] = 'new';
    var_dump(key($packed), key($snapshot), serialize($packed), serialize($snapshot));
}
