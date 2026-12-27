<?php
declare(strict_types=1);

final class HeldValue {
    public function __destruct() {
        echo "released ", (new DateTimeZone('UTC'))->getName(), "\n";
    }
}

function boxed(array $values): ArrayObject {
    return new ArrayObject($values, ArrayObject::ARRAY_AS_PROPS);
}

for ($i = 0; $i < 160; ++$i) {
    $box = boxed([$i]);
}
var_dump($box[0]);

$cell = 'initial';
$held = new HeldValue();
$weak = WeakReference::create($held);
$box = boxed(['cell' => &$cell, 'object' => $held]);
unset($held);
$copy = $box->getArrayCopy();
$copy['cell'] = "live\0value";
var_dump($cell, $box['cell'], $weak->get() !== null);
unset($copy, $box);
var_dump($weak->get());

foreach (['UTC', 'invalid/zone', 123, 'UTC'] as $zone) {
    try {
        echo (new DateTimeZone($zone))->getName(), "\n";
    } catch (Throwable $e) {
        echo get_class($e), "\n";
    }
}

try {
    new ReflectionClass("NonexistentClassForCtorStorage");
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}
var_dump((new ReflectionClass(objectOrClass: HeldValue::class))->getName());
