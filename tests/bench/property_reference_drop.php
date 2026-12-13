<?php
// Median costs should be compared at several live object counts. Only the
// release of the owners is timed, with external references kept alive.
class PropertyOwner {
    public $value;
}
class TypedPropertyOwner {
    public int $value;
}
function timeRelease(int $count, string $class) {
    $owners = $refs = [];
    for ($i = 0; $i < $count; ++$i) {
        $owner = new $class;
        $owner->value = $i;
        $refs[] =& $owner->value;
        $owners[] = $owner;
    }
    unset($owner);
    $start = hrtime(true);
    unset($owners);
    $elapsed = hrtime(true) - $start;
    if (array_sum($refs) !== intdiv($count * ($count - 1), 2)) {
        throw new LogicException('Property values changed during release');
    }
    return $elapsed / $count;
}
$class = ($argv[2] ?? 'plain') === 'typed' ? TypedPropertyOwner::class : PropertyOwner::class;
timeRelease(64, $class);
echo timeRelease(max(1, (int)($argv[1] ?? 2048)), $class), "\n";
