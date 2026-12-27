<?php
// Release a shared prefix before the last owners in a declared property table.
class PropertyElement {
    public function __construct(public string $label) {}
    public function __destruct() {
        echo "drop $this->label\n";
    }
}
class PropertyOwners {
    public $text, $array, $object, $scalar, $lastArray, $lastObject, $suffix;
}

function releaseProperties(bool $keepCopy) {
    $holder = new PropertyOwners;
    $text = str_repeat('a', 16);
    $holder->text = $text;
    $holder->array = [new PropertyElement('array')];
    $holder->object = new PropertyElement('object');
    $holder->scalar = 42;
    $holder->lastArray = $holder->array;
    $holder->lastObject = $holder->object;
    $holder->suffix = new PropertyElement('suffix');
    $weak = WeakReference::create($holder->object);
    $shared = $holder->object;
    unset($shared);
    $copy = $keepCopy ? clone $holder : null;
    unset($holder);
    var_dump($weak->get() !== null, strlen($text));
    unset($copy);
    var_dump($weak->get());
}
releaseProperties(false);
releaseProperties(true);
