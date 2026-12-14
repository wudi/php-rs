<?php
class SharedElement {
    public function __construct(public string $name) {}
    public function __destruct() {
        echo "drop $this->name\n";
        $inner = [$this->name];
        $copy = $inner;
        unset($copy);
        var_dump($inner[0]);
    }
}

function shareAndRelease() {
    $original = [new SharedElement('array')];
    $weak = WeakReference::create($original[0]);
    $alias = $original;
    $another = $alias;
    unset($alias, $original);
    var_dump($weak->get() === $another[0]);
    unset($another);
    var_dump($weak->get());

    $object = new SharedElement('object');
    $weak = WeakReference::create($object);
    for ($i = 0; $i < 4; ++$i) {
        $copy = $object;
        unset($copy);
    }
    var_dump($weak->get() === $object);
    unset($object);
    var_dump($weak->get());

    $source = [new SharedElement('reference')];
    $ref =& $source;
    $copy = $ref;
    unset($ref, $copy);
    echo "last reference\n";
    unset($source);
    echo "done\n";
}

function suspendedRelease() {
    $values = [new SharedElement('suspended')];
    $shared = $values;
    unset($values);
    yield $shared[0]->name;
    unset($shared);
}
shareAndRelease();
$gen = suspendedRelease();
var_dump($gen->current());
unset($gen);
echo "closed\n";
