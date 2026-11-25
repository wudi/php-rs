<?php
#[AllowDynamicProperties]
class DynamicLocationTarget {}
class DynamicLocationMutation {
    public function __construct(
        public object $target,
        public int $grow,
        public bool $reinsert = true,
        public bool $compact = false,
    ) {}
    public function __toString(): string {
        unset($this->target->x);
        if ($this->compact) {
            for ($i = 0; $i < 4; $i++) { unset($this->target->{"k$i"}); }
        }
        for ($i = 0; $i < $this->grow; $i++) { $this->target->{"z$i"} = $i; }
        if ($this->reinsert) { $this->target->x = 'NEW'; }
        return 'rhs';
    }
}
foreach ([0, 3, 8, 20] as $grow) {
    $object = new DynamicLocationTarget;
    $object->x = 'OLD';
    $object->x .= new DynamicLocationMutation($object, $grow);
    var_dump($grow, $object->x ?? 'missing', $object->z0 ?? 'missing');
}
$object = new DynamicLocationTarget;
$object->x = 'OLD';
$object->x .= new DynamicLocationMutation($object, 0, false);
var_dump(isset($object->x));

$object = new DynamicLocationTarget;
$object->x = 'OLD';
for ($i = 0; $i < 7; $i++) { $object->{"k$i"} = $i; }
$object->x .= new DynamicLocationMutation($object, 1, true, true);
var_dump($object->x, $object->k4, $object->z0);

// Nested array mutation temporarily takes the value out of a still-live bucket.
$object = new DynamicLocationTarget;
$object->items[] = 1;
$object->items[] = 2;
$object->items['nested'][] = 3;
$object->items['nested'][] = 4;
$reference =& $object->items;
$reference[] = 5;
var_dump($object->items);

// Coercion can reenter property writes without retaining a table borrow.
class DynamicLocationTypedSource { public string $value = 'typed'; }
$typed = new DynamicLocationTypedSource;
$object = new DynamicLocationTarget;
$object->x =& $typed->value;
$object->x = new class($object) {
    public function __construct(public object $target) {}
    public function __toString(): string {
        for ($i = 0; $i < 3; $i++) { $this->target->{"p$i"} = $i; }
        return 'converted';
    }
};
var_dump($typed->value, $object->x, $object->p2);
