<?php
// Separate on the first deletion, with old holes before and after the cursor.
function sparseMap() {
    $a = ['gone' => 0, 'first' => 1, 17 => 2, 'middle' => 3,
          88 => 4, "tail\0key" => 5, 105 => 6];
    unset($a['gone'], $a[88], $a[105]);
    next($a);
    return $a;
}

foreach (['middle', 17, "tail\0key", 'first'] as $remove) {
    $a = sparseMap();
    $saved = $a;
    foreach ($a as $k => $v) {
        if ($k === $remove) {
            unset($a[$k]);
            var_dump(key($a), current($a), next($a), key($a));
            $a[] = 7;
            $a[$k] = 8;
        }
        echo bin2hex((string) $k), '=', $v, ' ';
    }
    echo "\n";
    var_dump(key($saved), current($saved), serialize($saved), serialize($a));
}

$a = sparseMap();
end($a);
next($a);
$copy = $a;
unset($a['middle']);
var_dump(key($copy), key($a), current($a), next($a));
foreach ($a as $k => $v) {
    unset($a[$k]);
}
$a[] = 9;
var_dump($a);

// A shared reference stays bound. A wrapper owned solely by the source
// separates, and deleting an alias leaves the original value alive.
$n = 11;
$local = 12;
$a = ['old' => 0, 'keep' => &$n, 'remove' => &$n, 'local' => &$local, 31 => 1];
unset($a['old'], $local);
$copy = $a;
unset($a['remove']);
$a['keep']++;
$a['local']++;
var_dump($n, $copy, $a);
foreach ($a as $k => &$v) {
    echo $k, "\n";
    if ($k === 'keep') {
        $held = $a;
        unset($a[$k]);
        $a[] = 14;
    }
    $v++;
}
unset($v);
var_dump($a, $held);

final class ValueWithDestructor {
    public function __construct(public string $id) {}
    public function __destruct() { echo "drop $this->id\n"; }
}
$a = ['old' => null, 'removed' => new ValueWithDestructor('removed'),
      9 => new ValueWithDestructor('survivor'), 'last' => new ValueWithDestructor('last')];
unset($a['old']);
$copy = $a;
unset($a['removed']);
echo "release snapshot\n";
unset($copy);
echo "release survivors\n";
unset($a);

// Repeatedly move the oldest key to the end, both with and without a snapshot.
function rotateMap(bool $shared) {
    $a = [];
    for ($i = 0; $i < 128; ++$i) {
        $a["key-$i"] = $i;
    }
    for ($i = 0; $i < 521; ++$i) {
        $k = array_key_first($a);
        $v = $a[$k];
        if ($shared) {
            $old = $a;
        }
        unset($a[$k]);
        $a[$k] = $v + 1;
        if ($shared && ($old[$k] !== $v || array_key_first($old) !== $k)) {
            echo "snapshot changed\n";
        }
    }
    return $a;
}
$solo = rotateMap(false);
$shared = rotateMap(true);
var_dump($solo === $shared, count($shared), array_key_first($shared),
         array_key_last($shared), array_sum($shared), key($shared));

$before = memory_get_usage();
$copies = [];
foreach ($shared as $k => $v) {
    $a = $shared;
    unset($a[$k]);
    $copies[] = $a;
}
$live = memory_get_usage();
unset($copies, $a);
var_dump($live > $before, memory_get_usage() < $live);

foreach (['', 'x', "é\0π", "\xff", "\xc3", str_repeat('a', 31),
          str_repeat('b', 1024), str_repeat('c', 20000)] as $left) {
    foreach (['', "\xa9", "中", "\0!", $left] as $right) {
        $s = $left . $right;
        echo strlen($s), ' ', bin2hex(substr($s, -4)), ' ',
             (int) (preg_match('//u', $s) === 1), "\n";
    }
}
