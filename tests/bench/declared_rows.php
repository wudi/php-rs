<?php
// Use the same array owners across fresh destinations. The final comparison
// includes every row and detects writes that modified the source.
final class RowDestination {
    public array $items = [];
    public function fill(array $rows) {
        foreach ($rows as $row) $this->items[] = $row;
    }
    public function add($row) { $this->items[] = $row; }
}
[, $mode, $size] = $argv;
$size = (int) $size;
$rounds = intdiv(131072, $size);
$rows = [];
for ($i = 0; $i < $size; ++$i) $rows[] = ['id' => $i, 'tier' => $i % 3];
$expected = $mode === 'scalar' ? range(0, $size - 1) : $rows;
$before = serialize($expected);
$start = hrtime(true);
for ($i = 0; $i < $rounds; ++$i) {
    $box = new RowDestination();
    switch ($mode) {
        case 'scalar':
        case 'explicit':
            foreach ($expected as $v) $box->items[] = $v;
            break;
        case 'implicit':
            $box->fill($rows);
            break;
        case 'method':
            foreach ($rows as $v) $box->add($v);
            break;
        case 'temporary':
            foreach ($rows as $v) $box->items[] = ['id' => $v['id'], 'tier' => $v['tier']];
            break;
        default:
            throw new InvalidArgumentException($mode);
    }
}
$elapsed = hrtime(true) - $start;
if ($box->items !== $expected || serialize($box->items) !== $before) throw new LogicException($mode);
echo hash('sha256', $before), ' ', $elapsed / ($rounds * $size), "\n";
