<?php
trait SharedMembers {
    public function fromTrait() {}
    public $traitField = 1;
    const TRAIT_VALUE = 1;
}
class PlainMembers {
    public function first() {}
    public function second() {}
}
class BaseMembers {
    public const BASE = 'parent';
    public $inherited = 2;
    public function overridden() {}
    public function retained() {}
}
class MixedMembers extends BaseMembers {
    use SharedMembers { fromTrait as alias; }
    public const CHILD = 'child';
    public $own = 3;
    public function ownMethod() {}
    public function overridden() {}
    public function __CaLL($name, $args) { echo $name, count($args), "\n"; }
}
class MagicChild extends MixedMembers {}
foreach ([PlainMembers::class, MixedMembers::class, MagicChild::class] as $name) {
    $rc = new ReflectionClass($name);
    var_dump(get_class_methods($name), array_keys($rc->getDefaultProperties()),
        array_keys($rc->getConstants()));
}
(new MagicChild)->missing(1, 2);
