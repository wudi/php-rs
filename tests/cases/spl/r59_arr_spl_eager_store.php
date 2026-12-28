<?php
// A shared source must be duplicated before the first iteration or write.
foreach ([ArrayIterator::class, ArrayObject::class] as $class) {
    $item = new stdClass;
    $ref = 'initial';
    $source = ['drop' => 0, 'one' => $item, 'two' => &$ref, 12 => 'drop'];
    unset($source['drop'], $source[12]);
    $store = new $class($source);
    debug_zval_dump($item);
    $source['one'] = null;
    $ref = 'updated';
    $store[] = 'tail';
    foreach ($store as $key => $value) {
        if ($key === 'one') $store['three'] = 'added';
        var_dump($key, $value === $item ? 'original' : $value);
    }
    var_dump($source, $store->getFlags());
}
