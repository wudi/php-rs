<?php
class Lookup {
    public function __construct(public array $values = []) {}
    public function find($needle) {
        return [in_array($needle, $this->values, true), array_search($needle, $this->values, true)];
    }
}
class IndexLookup extends Lookup {}
class EmptyLookup {}
function lookup($values, $needle) {
    $index = new IndexLookup($values);
    return $index->find($needle);
}
function member($needle, $values) {
    return in_array($needle, $values, true);
}
for ($i = 0; $i < 160; ++$i) {
    lookup(['aa', 'bb', 'cc'], 'bb');
    member('bb', ['aa', 'bb', 'cc']);
}
$packed = ['0', 0, "a\0b", 'gone', 'last', 'last'];
unset($packed[3]);
$hash = ['first' => 'x', 'second' => 'x', 7 => 'last'];
foreach ([$packed, $hash, []] as $values) {
    foreach (['', 0, '0', 'a', "a\0b", 'gone', 'x', 'last', false] as $needle) {
        var_dump(member($needle, $values), lookup($values, $needle));
    }
}
$alias = 'old';
$values = ['ref' => &$alias, 'second' => 'new'];
foreach (['old', 'new', 0] as $alias) {
    var_dump(member('new', $values), lookup($values, 'new'));
}

// Zero sends still run defaults. Without a constructor, arguments still run.
var_dump((new IndexLookup)->values, (new IndexLookup(values: $values))->find(0));
$side = 0;
new EmptyLookup;
new EmptyLookup(++$side);
var_dump($side);
class RefLookup {
    public function __construct(&$value) { $value++; }
}
new RefLookup($side);
var_dump($side);
try {
    new IndexLookup('bad');
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
