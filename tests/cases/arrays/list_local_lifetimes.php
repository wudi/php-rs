<?php
class ListItem {
    function __construct(public $name) {}
    function __destruct() { echo "drop $this->name\n"; }
}
function unpackRow($n) {
    $first = new ListItem('previous');
    $x = $n;
    $row = [&$x, [new ListItem('nested'), new ListItem('unused')], $n + 1];
    [$first, [$nested], $row] = $row;
    ++$x;
    var_dump($first, $nested->name, $row, $x);
    $alias =& $first;
    [$first, $alias, $last] = [1, 2, 3];
    var_dump($first, $alias, $last);
    $fields = ['x' => 4, -2 => 9];
    ['x' => $fields, -2 => $last] = $fields;
    var_dump($fields, $last);
}
unpackRow(5);
class ListCell { public int $value = 0; }
$cell = new ListCell;
$dest =& $cell->value;
try {
    [$before, $dest, $after] = [1, [], 3];
} catch (TypeError $error) {
    var_dump($before, $dest, isset($after));
}
foreach ([[11, 12], [13, 14]] as [$dest, $tail]) {
    var_dump($cell->value, $tail);
}
