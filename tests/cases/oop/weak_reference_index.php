<?php
interface Tagged {}
class ParentKey {}
final class ChildKey extends ParentKey implements Tagged {}

$map = new WeakMap;
$keys = $refs = [];
for ($i = 0; $i < 96; ++$i) {
    $keys[$i] = new ChildKey;
    $refs[$i] = WeakReference::create($keys[$i]);
    $map[$keys[$i]] = $i;
}
foreach (array_reverse(array_keys($keys)) as $i) {
    if (WeakReference::create($keys[$i]) !== $refs[$i]) echo "duplicate $i\n";
    if ($i % 3 === 0) unset($keys[$i]);
    if ($i % 3 === 1) {
        unset($refs[$i]);
        $refs[$i] = WeakReference::create($keys[$i]);
    }
}
var_dump(count($map), $refs[0]->get(), $refs[1]->get() === $keys[1], $map[$keys[2]]);
var_dump(is_a($refs[1]->get(), Tagged::class), is_subclass_of($keys[2], ParentKey::class),
         get_parent_class($keys[1]), (new ReflectionClass($keys[2]))->getInterfaceNames());
$watch = WeakReference::create($refs[1]);
unset($refs[1]);
var_dump($watch->get(), WeakReference::create($keys[1])->get() === $keys[1]);
$cycle = new stdClass;
$cycle->self = $cycle;
$ref = WeakReference::create($cycle);
$map[$cycle] = 'cycle';
unset($cycle, $keys);
gc_collect_cycles();
var_dump($ref->get(), $refs[2]->get(), count($map));

// A cycle may be the last owner of the wrapper while the key stays alive.
$key = new ChildKey;
$holder = new stdClass;
$holder->loop = $holder;
$holder->ref = WeakReference::create($key);
$old = WeakReference::create($holder->ref);
unset($holder);
gc_collect_cycles();
$fresh = WeakReference::create($key);
var_dump($old->get(), $fresh->get() === $key, $fresh === WeakReference::create($key));
