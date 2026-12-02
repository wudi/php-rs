<?php
class ParentSlot {
    private $value = 'private';
}
class PublicSlot extends ParentSlot {
    public $padding = 'padding';
    public $value = 'public';
    public function __get($name) { return "magic $name"; }
}
class OtherSlot {
    public $value = 'other';
}

$read = static function ($obj) { return $obj->value; };
$privateRead = $read->bindTo(null, ParentSlot::class);
$obj = new PublicSlot;
foreach ([$obj, $obj, new OtherSlot, $obj] as $receiver) {
    var_dump($read($receiver));
}
var_dump($privateRead($obj), $privateRead($obj), $read($obj));
$value =& $obj->value;
$value = 'updated';
var_dump($read($obj), $read($obj));
unset($obj->value);
var_dump($read($obj), $privateRead($obj));

class TypedSlot {
    public int $value = 4;
    public function readThis() { return $this->value; }
}
$typed = new TypedSlot;
var_dump($typed->readThis(), $typed->readThis(), $read($typed), $read($typed));
unset($typed->value);
try {
    $read($typed);
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}

$ghost = (new ReflectionClass(TypedSlot::class))->newLazyGhost(function ($obj) {
    echo "initialized\n";
    $obj->value = 32;
});
var_dump($read($ghost), $ghost->readThis(), $read($ghost));

class HookedSlot {
    private int $reads = 0;
    public int $value { get => ++$this->reads; }
}
$hook = new HookedSlot;
var_dump($read($hook), $read($hook), $read(new OtherSlot));

function readDays($obj) { return $obj->days; }
$ordinary = new class { public $days = 7; };
$interval = new DateInterval('P2D');
var_dump(readDays($ordinary), readDays($ordinary), readDays($interval), readDays($ordinary));
