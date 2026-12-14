<?php
function byValueArray($input) { return $input; }
function &byRefArray(&$input) { return $input; }
class TemporaryItem {
    public function __construct(private string $name) {}
    public function __destruct() { echo "drop $this->name\n"; }
}
function freshArray() { return [new TemporaryItem('first'), new TemporaryItem('second')]; }
function writeAt($input, $index, $value) { byValueArray($input)[$index] = $value; }
$copy = [1, 2];
for ($i = 0; $i < 3; ++$i) {
    writeAt($copy, $i, 7);
    byValueArray($copy)[0] = $i;
}
var_dump($copy);
byRefArray($copy)[0] = 8;
var_dump($copy);
$external = 5;
$copy[1] =& $external;
writeAt($copy, 1, 17);
var_dump($external);
class TypedArrayItem { public string $label = 'start'; }
$item = new TypedArrayItem;
$copy[0] =& $item->label;
writeAt($copy, 0, 27);
var_dump($item->label);
freshArray()[0] = 3;
echo "done\n";
