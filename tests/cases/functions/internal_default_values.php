<?php
// Omitted and named arguments must get independent array defaults.
class ValuesIterator extends ArrayIterator {}
function makeValues() {
    return new ArrayObject(iteratorClass: ValuesIterator::class);
}
for ($i = 0; $i < 150; ++$i) {
    $values = makeValues();
    $values[] = $i;
}
$other = makeValues();
var_dump($values->getArrayCopy(), $other->getArrayCopy(), $other->getFlags(),
    get_class($other->getIterator()), (new ArrayObject())->getIteratorClass());

$iter = new ArrayIterator(flags: ArrayIterator::ARRAY_AS_PROPS);
$iter['key'] = 1;
var_dump($iter->key, (new ArrayIterator())->getArrayCopy());
var_dump(str_pad('x', 5, pad_type: STR_PAD_BOTH), array_keys(['k' => null, 3]));
try {
    array_keys(['k' => null], strict: true);
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
