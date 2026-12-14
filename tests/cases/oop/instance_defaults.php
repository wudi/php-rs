<?php
class EmptyInstance {}
class DefaultsParent {
    protected array $data = [3];
    public function append($v) { $this->data[] = $v; }
    public function data() { return $this->data; }
}
class DefaultsChild extends DefaultsParent {
    public int $count;
    public function __construct(public readonly int $id) {}
}
for ($i = 0; $i < 3; ++$i) {
    $a = new DefaultsChild($i);
    $b = new DefaultsChild($i + 1);
    $a->append($i);
    var_dump((array) new EmptyInstance, (array) new stdClass, $a->data(), $b->data());
    var_dump(isset($a->count), $a->id, $b->id);
    $list = new ArrayObject;
    $list[] = $a->id;
    var_dump($list->getArrayCopy());
}
