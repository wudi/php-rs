<?php
class TableOwner {
    public int $id = 1;
    public array $list = [];
    public array $map = [];
    public bool $valid = true;
    public mixed $last = null;
}
class AtEnd {
    public function __destruct() {
        global $text;
        echo "destructor\n";
        debug_zval_dump($text);
    }
}
$text = str_repeat("ab\0", 5);
$owner = new TableOwner();
$owner->list = [$text, 'gap', null, $text];
$owner->map = [$text => $text, -1 => false, '01' => $text, 1 => 7];
unset($owner->list[1], $owner->map[-1]);
$snapshot = clone $owner;
$owner->list[0] = 'changed';
$owner->map['01'] = 'new';
debug_zval_dump($text);
var_dump($snapshot->map['01'], $owner->map['1'], $owner->list[1] ?? false);
unset($owner);
debug_zval_dump($text);
$snapshot->last = new AtEnd();
unset($snapshot);
debug_zval_dump($text);
