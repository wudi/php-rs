<?php
function collectPairs($input, $key, $value) {
    $out = [];
    foreach ($input as $key => $value) {
        $out[] = [$key, $value];
    }
    return [$key, $value, $out];
}
function aliasPair($input) {
    $out = [];
    foreach ($input as $same => $same) {
        $out[] = $same;
    }
    return $out;
}
function referencedKey($input, &$key) {
    foreach ($input as $key => $item) {
        if ($item === 22) break;
    }
    return $item;
}
$key = str_repeat('k', 20);
$rows = [$key => 'text', 'hole' => false, 8 => [11], -3 => 22];
unset($rows['hole']);
$old = ['shared'];
for ($i = 0; $i < 120; ++$i) {
    $packed = collectPairs([1, 2, 3], null, null);
    $mixed = collectPairs($rows, $old, $old);
    $same = aliasPair($rows);
    $item = referencedKey($rows, $last);
}
var_dump($packed, $mixed, $same, $item, $last, $old);
$ref = 'linked';
$rows['ref'] =& $ref;
var_dump(collectPairs($rows, 'start', 1), collectPairs([], 'start', 1));
class LastOwner {
    public function __construct(private $name) {}
    public function __destruct() { echo "drop $this->name\n"; }
}
var_dump(collectPairs(['k' => 'v'], new LastOwner('key'), new LastOwner('value')));
