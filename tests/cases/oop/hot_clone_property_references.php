<?php
#[AllowDynamicProperties]
class CloneLeaf {
    public $value = 11;
    public int $typed = 15;
}
class CloneContainer {
    public CloneLeaf $leaf;
    public function __construct() {
        $this->leaf = new CloneLeaf();
    }
    public function copy() {
        return $this->receive(clone $this->leaf);
    }
    public function receive($copy) {
        return $copy;
    }
}
$c = new CloneContainer();
for ($i = 0; $i < 200; $i++) {
    $copy = $c->copy();
}
foreach (['value', 'typed', 'dynamic'] as $name) {
    $c->leaf->$name = 11;
    $alias =& $c->leaf->$name;
    unset($alias);
    $copy = $c->copy();
    $copy->$name = 32;
    var_dump($name, $c->leaf->$name, $copy->$name);
    $alias =& $c->leaf->$name;
    $copy = $c->copy();
    $copy->$name = 73;
    var_dump($c->leaf->$name, $alias, $copy->$name);
    unset($alias);
}
$alias =& $c->leaf->typed;
$copy = $c->copy();
unset($c->leaf->typed);
try {
    $alias = 'invalid';
} catch (TypeError $e) {
    echo "typed alias retained\n";
}
var_dump($copy->typed);
unset($copy->typed);
$alias = 'released';
var_dump($alias);
