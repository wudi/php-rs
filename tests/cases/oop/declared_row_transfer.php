<?php
class RowBox {
    public array $items = [];
    public function append($row) { $this->items[] = $row; }
}
function addRow($box, $row) { $box->items[] = $row; }
$box = new RowBox;
$n = 0;
$row = ['id' => 0, 'live' => &$n];
for ($i = 0; $i < 40; ++$i) {
    $row['id'] = $i;
    if ($i & 1) $box->append($row);
    else addRow($box, $row);
    if ($i === 4) $copy = $box->items;
}
$n = 7;
$row['id'] = -1;
$box->items[2]['id'] = 200;
echo json_encode([$copy, $box->items[0], $box->items[2], $box->items[39], $row]), "\n";
$box->items = [[1],[2]];
$box->items[] = $box->items;
$box->append($box->items);
$alias =& $box->items;
addRow($box, $alias);
echo json_encode($alias), "\n";
unset($alias);
class RowOwner {
    function __construct(public $key) {}
    function __destruct() { echo 'drop ', $this->key, "\n"; }
}
$box = new RowBox;
for ($i = 0; $i < 10; ++$i) $box->items[] = [new RowOwner($i)];
$saved = $box->items;
$box->append([new RowOwner('last')]);
unset($box);
echo "saved\n";
unset($saved);
