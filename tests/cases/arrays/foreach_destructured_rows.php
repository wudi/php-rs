<?php
function readRows($rows, $firstOnly = false) {
    $out = [];
    foreach ($rows as $key => [, $name, $value]) {
        $out[$key] = [$name, $value];
        if ($firstOnly) break;
    }
    return $out;
}

function nestedRows($groups) {
    $sum = 0;
    foreach ($groups as $rows) {
        foreach ($rows as [$value]) $sum += $value;
    }
    return $sum;
}

$row = [1, 'first', 2];
$rows = [&$row, [3, 'skip', 4], [5, 'last', 6]];
unset($rows[1]);
$it = new ArrayIterator($rows);
for ($i = 0; $i < 120; ++$i) {
    readRows($rows);
    readRows($it, true);
    nestedRows([$rows, [], $rows]);
}
var_dump(readRows($rows), readRows($it, true), $it->key());
$row[1] = 'changed';
var_dump(readRows($it), $it->valid(), nestedRows([$rows, [], $rows]));
var_dump(readRows(['a' => &$row, 'b' => [9, 'end', 10]]));

class RowIterator extends ArrayIterator {
    public function current(): mixed {
        echo "current\n";
        return parent::current();
    }
}
var_dump(readRows(new RowIterator($rows)));
function streamRows($rows) {
    try {
        yield from $rows;
    } finally {
        echo "closed\n";
    }
}
$stream = streamRows($rows);
var_dump(readRows($stream, true), $stream->key());
unset($stream);
var_dump(readRows(streamRows($rows), true));
