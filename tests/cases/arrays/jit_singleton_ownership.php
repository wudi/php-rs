<?php
function receiveOne($items) {
    return $items;
}
function wrapOne($key, $value) {
    $list = [$value];
    $table = [$key => [$value]];
    return [$list, $table, receiveOne([$value])];
}
function makeKey($i) {
    return (string) $i;
}
function temporaryKey($i, $value) {
    return [makeKey($i) => $value . '!'];
}
function iterate($items) {
    $out = [];
    foreach ($items as $key => $value) {
        $out[] = [$key => [$value]];
    }
    return $out;
}
class OneGroup implements IteratorAggregate {
    public function __construct(private array $items) {}
    public function getIterator(): Traversable { return new ArrayIterator($this->items); }
}
for ($i = 0; $i < 240; ++$i) {
    $value = ['a' => $i];
    [$a, $b, $c] = wrapOne('07', $value);
    $a[0]['a']++;
    $value['a'] = -1;
    $tmp = temporaryKey($i, 'v');
    $out = iterate($i % 2 ? new OneGroup($tmp) : $tmp);
}
var_dump($a, $b, $c, $out, iterate(new OneGroup([])));
$ref = 31;
$alias =& $ref;
[$a, $b, $c] = wrapOne('0', $alias);
$ref++;
var_dump($a, $b, $c);
try {
    wrapOne([], new stdClass);
} catch (TypeError $e) {
    echo get_class($e), "\n";
}
