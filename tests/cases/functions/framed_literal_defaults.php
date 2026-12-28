<?php
// A scoped parser must see the supplied count, even with spare argument slots.
function defaults($data) {
    $store = new ArrayObject($data);
    $it = new ArrayIterator($data);
    return [$store->getFlags(), $store->getIteratorClass(), $it->getFlags(), $it->getArrayCopy()];
}
for ($i = 0; $i < 100; ++$i) {
    $result = defaults(['a' => 7]);
}
var_dump($result, defaults([]));
$store = new ArrayObject(flags: ArrayObject::ARRAY_AS_PROPS);
$store->value = 42;
var_dump($store->getArrayCopy(), $store->getFlags());
$method = [$store, 'offsetGet'];
var_dump($method('value'));
try {
    $store->offsetGet(unknown: 1);
} catch (Throwable $e) {
    echo $e->getMessage(), "\n";
}

// Mix literal suffixes with constant expressions, holes and UNKNOWN defaults.
class Text {
    public function __toString(): string {
        $caller = debug_backtrace(0, 2)[1];
        echo $caller['function'], ' ', count($caller['args']), "\n";
        return str_repeat('&amp;', '2');
    }
}
var_dump(html_entity_decode(new Text), html_entity_decode(string: '&lt;', encoding: 'UTF-8'));
var_dump(array_keys(['a' => null, 'b' => 0]), array_keys(['a' => null, 'b' => 0], null, true));
function parse($query, &$out) {
    parse_str($query, $out);
    return array_replace($out, ['z' => 1]);
}
$alias =& $out;
var_dump(parse('a=2&b[]=3', $out), $alias);
