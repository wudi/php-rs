<?php
#[AllowDynamicProperties]
final class RegisteredValue {
    public int $number = 1;
    public string $missing;
    public string $label {
        set => strtoupper($value);
    }
    public array $rows = [];
    public ?self $next = null;
    public function __destruct() {
        echo "drop $this->label $this->number\n";
    }
}

function copyValue(RegisteredValue $original, bool $fail): WeakReference {
    var_dump(isset($temporary));
    $temporary = clone $original;
    $temporary->label = 'copy';
    $temporary->rows[0][0] = 'C';
    $temporary->extra['k'] .= '!';
    $temporary->number++;
    $weak = WeakReference::create($temporary);
    var_dump(isset($temporary->missing), $original->rows, $original->extra, $temporary->extra);
    if ($fail) {
        throw new RuntimeException('unwind');
    }
    return $weak;
}

$owner = new RegisteredValue;
$owner->label = 'source';
$owner->extra = ['k' => 'old'];
$owner->rows = ['source'];
$alias =& $owner->number;
foreach ([false, true, false] as $fail) {
    try {
        $dead = copyValue($owner, $fail);
        var_dump($dead->get());
    } catch (RuntimeException $e) {
        echo $e->getMessage(), "\n";
    }
    try {
        $alias = [];
    } catch (TypeError $e) {
        echo "typed $alias\n";
    }
}
$weak = WeakReference::create($owner);
unset($owner);
$alias = 'free';
var_dump($weak->get(), $dead->get(), $alias);

$cycle = new RegisteredValue;
$cycle->label = 'cycle';
$cycle->next = $cycle;
$weakCycle = WeakReference::create($cycle);
unset($cycle);
gc_collect_cycles();
var_dump($weakCycle->get());

$first = new stdClass;
$id = spl_object_id($first);
$watch = WeakReference::create($first);
unset($first);
$second = new stdClass;
var_dump($watch->get(), spl_object_id($second) === $id);
