<?php
class ReleaseItem {
    public function __construct(public string $label) {}
    public function __destruct() { echo "release $this->label\n"; }
}
class ReleaseBox {
    public int $number;
    public array $items = [];
    public array $view {
        get => $this->items;
        set { $this->items = $value; }
    }
}
$n = 3;
$box = new ReleaseBox;
$box->number =& $n;
$box->view = ['left' => new ReleaseItem('L'), 'hole' => null, 'right' => new ReleaseItem('R')];
unset($box->items['hole']);
$clone = clone $box;
$clone->items['extra'] = new ReleaseItem('E');
$clone->items['left'] = new ReleaseItem('C');
$nested = ['orig' => $box->view, 'copy' => [$clone->view, $clone->view]];
unset($box);
try {
    $n = [];
} catch (TypeError $error) {
    echo "typed\n";
}
var_dump($clone->number, array_keys($nested['orig']), array_keys($clone->items));
unset($clone);
$n = [];
var_dump($n);
unset($nested['orig']);
echo "last copy\n";
unset($nested);

foreach ([1, 3, 4, 7, 8, 15, 16, 32, 33, 16360, 16361] as $length) {
    $left = str_repeat("a", $length - 1) . "\0";
    $right = $left . $left;
    $row = [$left => $right, 'value' => $left];
    $copy = $row;
    $copy[$left][0] = 'b';
    var_dump(strlen($right), $row[$left] === $left . $left, $copy[$left] !== $right);
}
