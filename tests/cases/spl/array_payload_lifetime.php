<?php
function entries(iterable $items): void {
    foreach ($items as $key => $value) echo "$key=$value ";
    echo "\n";
}

// The input, iterator views, and cloned containers have different owners.
$input = ['a' => 1, 4 => 2, 'z' => 3];
$it = new ArrayIterator($input);
$input['a'] = 99;
$it->seek(1);
$peer = clone $it;
$peer['a'] = 10;
unset($peer[4]);
$peer[] = 5;
entries($input);
entries($peer);
entries($it);
$roundTrip = unserialize(serialize($it));
$roundTrip['z'] = 30;
entries($roundTrip);
entries($it);

$box = new ArrayObject($input, ArrayObject::ARRAY_AS_PROPS);
$view = $box->getIterator();
$copy = clone $box;
$view['z'] = 8;
$copy['a'] = 100;
entries($box);
entries(unserialize(serialize($copy)));
unset($box, $view, $copy, $input, $it, $peer, $roundTrip);

// A cloned view owns its source. The source owns the container, whose
// backing array closes the cycle. Keep one view live across a collection.
function viewCycle(): void {
    $box = new ArrayObject();
    $view = $box->getIterator();
    $peer = clone $view;
    $box['peer'] = $peer;
    $watch = WeakReference::create($box);
    unset($box, $peer);
    var_dump(gc_collect_cycles(), $watch->get()['peer'] === $view['peer']);
    unset($view);
    var_dump(gc_collect_cycles(), $watch->get(), gc_collect_cycles());
}
viewCycle();
viewCycle();

$direct = new ArrayIterator();
$direct['self'] = $direct;
$watch = WeakReference::create($direct);
unset($direct);
var_dump(gc_collect_cycles(), $watch->get());
