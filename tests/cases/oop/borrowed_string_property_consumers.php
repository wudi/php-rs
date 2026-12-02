<?php
class BorrowedPropertyText {
    public $text = "a\0b";
}

class BorrowedPropertyHook {
    public string $text {
        get {
            echo "hook\n";
            return "a\0b";
        }
    }
}

class BorrowedPropertyMagic {
    public string $text;

    public function __get($name) {
        echo "magic $name\n";
        return "a\0b";
    }
}

class BorrowedPropertyComparison {
    private const STATE = "a\0b";
    private string $text = self::STATE;

    public function matches(): bool {
        return self::STATE === $this->text;
    }
}

function propertyEquals($object, $expected): bool {
    if ($object->text === $expected) {
        return true;
    }
    return false;
}

function propertyDiffers($object): bool {
    return "a\0b" !== $object->text;
}

function propertyLength($object): int {
    return strlen($object->text);
}

$comparison = new BorrowedPropertyComparison;
var_dump($comparison->matches(), $comparison->matches());
$object = new BorrowedPropertyText;
for ($i = 0; $i < 3; ++$i) {
    var_dump(propertyEquals($object, "a\0b"), propertyDiffers($object), propertyLength($object));
}
$object->text = 'different';
var_dump(propertyEquals($object, "a\0b"), propertyDiffers($object), propertyLength($object));

$alias = &$object->text;
$alias = "ab";
var_dump(propertyEquals($object, "ab"), propertyDiffers($object), propertyLength($object));
$alias = 23;
var_dump(propertyEquals($object, "23"), propertyDiffers($object), propertyLength($object));
$alias = [];
try {
    propertyLength($object);
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}

$magic = new BorrowedPropertyMagic;
unset($magic->text);
foreach ([new BorrowedPropertyHook, $magic] as $other) {
    var_dump(propertyEquals($other, "a\0b"), propertyDiffers($other), propertyLength($other));
}
