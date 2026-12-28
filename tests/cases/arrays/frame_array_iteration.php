<?php
// Keep dynamic string, array and object aliases alive across frame retirement.
class FrameArrayItem {
    public function __construct(public string $id) {}
    public function __destruct() { echo "drop $this->id\n"; }
}

function consumeFrame($text, $again, $packed, $same, $hash, $item, &$ref, $throw) {
    $local = $packed;
    $local[0] .= '!';
    $hash[$text][] = $item;
    $ref[] = [$again, $same[0], $local[0], count($hash[$text])];
    if ($throw) {
        throw new RuntimeException($item->id);
    }
    return $local;
}

$log = [];
foreach ([false, true, false] as $i => $throw) {
    $key = "key-$i";
    $item = new FrameArrayItem($key);
    $packed = [$key, $item];
    $hash = [$key => $packed, 'empty' => []];
    try {
        $result = consumeFrame($key, $key, $packed, $packed, $hash, $item, $log, $throw);
        echo $result[0], ' ', $packed[0], "\n";
        unset($result);
    } catch (RuntimeException $e) {
        echo "caught ", $e->getMessage(), "\n";
        unset($e);
    }
    echo count($hash[$key]), ' ', count($hash['empty']), "\n";
    unset($packed, $hash, $item);
}
echo json_encode($log), "\n";

// Test packed gaps, mixed keys, live references and both foreach fetch forms.
$ref = 'start';
$mixed = ['first' => 'a', 7 => 'b', '08' => 'c', 'last' => &$ref];
$gaps = ['zero', 'one', 'two', 'three'];
unset($gaps[1], $mixed[7]);
foreach ([[], ['x', 'y'], $gaps, $mixed] as $source) {
    $it = new ArrayIterator($source);
    foreach ($it as $k => $v) {
        echo gettype($k), '/', $k, '=', $v, ' ';
    }
    var_dump($it->valid());
    $ref .= '+';
    foreach ($it as $v) echo $v, ' ';
    echo "\n";
}

$it = new ArrayIterator(['a' => 1, 'b' => 2, 'c' => 3]);
foreach ($it as $key => $value) {
    echo "$key=$value ";
    if ($key === 'a') {
        unset($it['b']);
        $it['d'] = 4;
    }
}
echo "\n";

// A shared, dense hash table can supply objects without materializing a
// writable view. Retain both key and object after the cursor is exhausted.
$rows = [];
for ($i = 0; $i < 12; ++$i) {
    $rows["field\0$i"] = (object) ['value' => $i];
}
$it = new ArrayIterator($rows);
foreach ($it as $key => $row) {
    if ($row !== $rows[$key]) throw new LogicException('lost identity');
    $row->value *= 2;
}
echo bin2hex($key), ' ', $row->value, ' ', count($rows), "\n";
$sum = 0;
foreach ($it as $row) $sum += $row->value;
echo $sum, "\n";
