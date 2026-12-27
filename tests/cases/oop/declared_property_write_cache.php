<?php
class CounterSlot {
    public int $value = 0;
}
class PlainSlot {
    public $padding = 'keep';
    public $value = 0;
    public function __set($name, $value) { echo "magic $name $value\n"; }
}
function writeValue($obj, $value) { $obj->value = $value; }
function addValue($obj, $value) { $obj->value += $value; }
function subtractValue($obj, $value) { $obj->value -= $value; }

$counter = new CounterSlot;
$plain = new PlainSlot;
foreach ([$counter, $counter, $plain, $counter, $plain] as $i => $receiver) {
    writeValue($receiver, $i * 2);
    addValue($receiver, 3);
    subtractValue($receiver, 2);
    var_dump($receiver->value);
}
var_dump($plain->padding);
writeValue($counter, '34');
var_dump($counter->value);
try {
    writeValue($counter, new stdClass);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
$alias =& $counter->value;
writeValue($counter, 21);
addValue($counter, 8);
var_dump($alias);

writeValue($plain, PHP_INT_MAX);
addValue($plain, 1);
var_dump(is_float($plain->value));
unset($plain->value);
writeValue($plain, 99);

class ScopedWriteSlot {
    public private(set) int $value = 0;
}
$scoped = new ScopedWriteSlot;
$setter = static function ($target, $n) { $target->value = $n; };
$inside = $setter->bindTo(null, ScopedWriteSlot::class);
$inside($scoped, 10);
$inside($scoped, 11);
try {
    $setter($scoped, 12);
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
var_dump($scoped->value);

class DestructingSlotValue {
    public function __construct(private PlainSlot $target) {}
    public function __destruct() {
        echo "destroy ", $this->target->value, "\n";
        $this->target->value = 100;
    }
}
$plain = new PlainSlot;
writeValue($plain, new DestructingSlotValue($plain));
writeValue($plain, 40);
var_dump($plain->value);

function stepValue($object) {
    return [$object->value++, ++$object->value, $object->value--, --$object->value];
}

function combineValue($object, $amount) {
    return [
        $object->value += $amount, $object->value -= 1, $object->value *= 3,
        $object->value &= 15, $object->value |= 4, $object->value ^= 1,
    ];
}

$meter = new CounterSlot;
$otherMeter = new PlainSlot;
foreach ([$meter, $meter, $otherMeter, $meter, $otherMeter] as $object) {
    var_dump(stepValue($object), combineValue($object, 4), $object->value);
}
$alias = &$meter->value;
var_dump(stepValue($meter), combineValue($meter, 3), $alias);
$alias = PHP_INT_MAX;
try {
    stepValue($meter);
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}
var_dump($alias === PHP_INT_MAX);

class HookedCounterSlot {
    public int $value = 4 {
        get {
            echo "read hook\n";
            return $this->value;
        }
        set {
            echo "write hook\n";
            $this->value = $value;
        }
    }
}
var_dump(stepValue(new HookedCounterSlot));

class BagSlot {
    public int $writes = 0;
    public int $value {
        set {
            ++$this->writes;
            if ($value < 0) {
                throw new DomainException('negative');
            }
            $this->value = $value + 1;
        }
    }
    public function replace(int $input): int {
        $this->value = $input;
        return $this->value;
    }
}
class OtherBagSlot extends BagSlot {
    public int $value {
        get => $this->value * 2;
        set {
            ++$this->writes;
            $this->value = $value + 3;
        }
    }
}
$bags = [new BagSlot, new OtherBagSlot];
$sum = 0;
for ($i = 0; $i < 300; ++$i) {
    $bag = $bags[$i % 2];
    writeValue($bag, $i);
    $sum += $bag->replace($i);
}
var_dump($sum, $bags[0]->writes, $bags[1]->writes);
foreach ([-1, [], '24'] as $input) {
    try {
        writeValue($bags[0], $input);
    } catch (Throwable $e) {
        echo get_class($e), "\n";
    }
    var_dump($bags[0]->value, $bags[0]->writes);
}

class Payload {
    public function __construct(public int $id) {}
}
class DerivedPayload extends Payload {}
class PayloadSlot {
    public int $writes = 0;
    public Payload $data {
        set (mixed $value) {
            ++$this->writes;
            $this->data = $value;
        }
    }
}
function fillPayload(PayloadSlot $slot, $value) {
    $slot->data = $value;
}
for ($i = 0; $i < 150; ++$i) {
    $slot = new PayloadSlot;
    fillPayload($slot, new Payload($i));
}
var_dump($slot->writes, $slot->data->id);
fillPayload($slot, new DerivedPayload(17));
try {
    fillPayload($slot, new stdClass);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump($slot->writes, $slot->data->id);
$fresh = new PayloadSlot;
try {
    fillPayload($fresh, false);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump($fresh->writes, isset($fresh->data));

class ObservedPayload extends Payload {
    public function __construct(private PayloadSlot $slot) {}
    public function __destruct() {
        echo "replacement ", $this->slot->data->id, "\n";
    }
}
fillPayload($fresh, new ObservedPayload($fresh));
fillPayload($fresh, new Payload(42));
var_dump($fresh->writes);
