<?php
// A direct iterator owns a copy. Looking up an offset must leave its position alone.
function walk(ArrayIterator $it, callable $visit): void {
    foreach ($it as $key => $value) {
        echo json_encode([$key, $value, $it->offsetGet($key), $it->key()]), "\n";
        $visit($it, $key);
    }
    var_dump($it->valid(), $it->key());
}

$rows = ['a' => (object)['n' => 1], 'b' => (object)['n' => 2], 'c' => (object)['n' => 3]];
$it = new ArrayIterator($rows);
walk($it, function ($it, $key) {
    if ($key === 'a') $it->next();
});
foreach ($it as $value) echo $value->n, "\n";
walk($it, function ($it, $key) {
    if ($key === 'a') {
        unset($it['b']);
        $it['d'] = (object)['n' => 4];
    }
});
echo json_encode($rows), "\n";

$list = [10, 20, 30, 40];
$it = new ArrayIterator($list);
walk($it, function ($it, $key) {
    if ($key === 0) {
        $alias =& $it[2];
        $alias = 31;
        unset($it[1]);
    }
});
unset($list[1]);
$list[3] =& $last;
$last = 40;
walk(new ArrayIterator($list), function ($it, $key) use (&$last) {
    if ($key === 0) $last = 41;
});

$values = [0 => null, '00' => 'leading', -2 => 'negative', 'end' => true];
$owner = new ArrayObject($values);
$view = $owner->getIterator();
foreach (['0', '00', '-2', 'end'] as $key) {
    var_dump($owner->offsetExists($key), $owner->offsetGet($key), $view[$key]);
}
walk($view, function ($it, $key) use ($owner) {
    if ($key === 0) {
        unset($owner['00']);
        $owner->append('added');
    }
});
echo json_encode($owner->getArrayCopy()), "\n";

// The missing-key handler can replace the table before offsetGet returns.
$it = new ArrayIterator($rows);
$it->rewind();
set_error_handler(function ($level, $message) use ($it) {
    echo $message, "\n";
    $it->__construct(['new' => 5]);
});
var_dump($it->offsetGet('missing'));
restore_error_handler();
var_dump($it->key(), $it->current(), $it['new'] ?? null, $it['missing'] ?? 'absent');

// A nested by-reference walk shares the outer cursor and exposes buckets.
$numbers = [1, 2, 3, 4];
$it = new ArrayIterator($numbers);
foreach ($it as $key => $value) {
    echo "$key=$value\n";
    if ($key === 0) {
        foreach ($it as $inner => &$slot) {
            $slot *= 10;
            if ($inner === 1) break;
        }
        unset($slot);
    }
}
var_dump($numbers, $it->getArrayCopy());
